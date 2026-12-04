"""CNKI expert-search adapter for metadata and abstracts.

The adapter uses the user's own interactive browser session. It does not download
papers, bypass authentication, or attempt to defeat security verification.
"""

from __future__ import annotations

import hashlib
import logging
import os
import re
import shutil
import time
import unicodedata
from datetime import date, datetime
from pathlib import Path
from typing import Any, Literal
from urllib.parse import parse_qs, urljoin, urlparse

from bs4 import BeautifulSoup, Tag
from pydantic import Field
from selenium import webdriver
from selenium.common.exceptions import (
    StaleElementReferenceException,
    TimeoutException,
    WebDriverException,
)
from selenium.webdriver.common.by import By
from selenium.webdriver.edge.service import Service
from selenium.webdriver.remote.webelement import WebElement
from selenium.webdriver.support import expected_conditions as EC
from selenium.webdriver.support.ui import WebDriverWait

from sci_git_search.models import (
    AbstractStatus,
    AccessLocation,
    AccessStatus,
    PaperRecord,
    Provenance,
    SearchBatch,
    SearchQuery,
    StrictModel,
)
from sci_git_search.sources.base import SourceAdapter

LOGGER = logging.getLogger(__name__)


DOMESTIC_EXPERT_SEARCH_URL = (
    "https://kns.cnki.net/kns8s/AdvSearch"
    "?type=expert&classid=WD0FTY92&rlang=CHINESE&language=CHS"
)
OVERSEAS_HOME_URL = "https://oversea.cnki.net/index/"
OVERSEAS_EXPERT_SEARCH_URL = "https://oversea.cnki.net/kns8s/advsearch?language=en"
AUTO_PORTAL_URL = "https://www.cnki.net/"
ALLOWED_SEARCH_HOSTS = {"kns.cnki.net", "oversea.cnki.net"}

SORT_OPTIONS = {
    "relevance": {"id": "FFD", "directions": {"desc"}},
    # ``date`` is the cross-source spelling commonly produced by ChatGPT jobs.
    # CNKI calls the same field publication time and exposes it as ``PT``.
    "date": {"id": "PT", "directions": {"asc", "desc"}},
    "publication_time": {"id": "PT", "directions": {"asc", "desc"}},
    "citation_count": {"id": "CF", "directions": {"asc", "desc"}},
    "download_count": {"id": "DFR", "directions": {"asc", "desc"}},
    "comprehensive": {"id": "ZH", "directions": {"desc"}},
}

FACET_GROUPS = {
    "source_categories": {"groupid": "LYBSM", "label": "来源类别"},
    "disciplines": {"groupid": "CCL", "label": "学科"},
}

FACET_OPTION_ALIASES = {
    "source_categories": {
        "EI来源期刊": "EI",
        "EI收录期刊": "EI",
        "SCI来源期刊": "SCI",
        "SCI收录期刊": "SCI",
    }
}

DOCUMENT_TYPE_BY_DATABASE = {
    "CJFQ": "journal_article",
    "CAPJ": "journal_article",
    "ZHYX": "journal_article",
    "CJTL": "journal_article",
    "CDFD": "doctoral_dissertation",
    "CMFD": "master_dissertation",
    "CPFD": "conference_paper",
    "IPFD": "conference_paper",
    "CCND": "newspaper_article",
}

DOCUMENT_TYPE_BY_LABEL = {
    "期刊": "journal_article",
    "博士": "doctoral_dissertation",
    "博士论文": "doctoral_dissertation",
    "硕士": "master_dissertation",
    "硕士论文": "master_dissertation",
    "会议": "conference_paper",
    "报纸": "newspaper_article",
    "图书": "book",
    "年鉴": "yearbook",
    "专利": "patent",
    "标准": "standard",
    "法律法规": "law_or_regulation",
    "Journals": "journal_article",
    "Doctoral Dissertations": "doctoral_dissertation",
    "Master's Theses": "master_dissertation",
    "Conferences": "conference_paper",
    "Newspapers": "newspaper_article",
}

PROFILE_CACHE_PATHS = (
    "BrowserMetrics",
    "Default/Cache",
    "Default/Code Cache",
    "Default/GPUCache",
    "Default/Service Worker/CacheStorage",
    "GrShaderCache",
    "ShaderCache",
    "chrome_debug.log",
    "DevToolsActivePort",
)


def default_profile_dir() -> Path:
    """Keep cookies outside the repository in an operating-system state directory."""

    explicit = os.environ.get("SCI_GIT_SEARCH_STATE_DIR")
    if explicit:
        base = Path(explicit).expanduser()
    elif os.name == "nt" and os.environ.get("LOCALAPPDATA"):
        base = Path(os.environ["LOCALAPPDATA"]) / "sci-git"
    elif os.environ.get("XDG_STATE_HOME"):
        base = Path(os.environ["XDG_STATE_HOME"]) / "sci-git"
    else:
        base = Path.home() / ".local" / "state" / "sci-git"
    return base / "edge-profile"


class CNKIBrowserSettings(StrictModel):
    headless: bool = False
    driver_path: Path | None = None
    profile_dir: Path = Field(default_factory=default_profile_dir)
    portal: Literal["auto", "domestic", "overseas"] = "auto"
    page_timeout_seconds: int = Field(default=30, ge=5, le=300)
    verification_timeout_seconds: int = Field(default=600, ge=30, le=3600)


def _clean_text(value: str | None) -> str | None:
    if value is None:
        return None
    without_format_controls = "".join(
        character for character in value if unicodedata.category(character) != "Cf"
    )
    cleaned = re.sub(r"\s+", " ", without_format_controls).strip()
    return cleaned or None


def _normalize_facet_option(filter_name: str, option: object) -> str:
    cleaned = _clean_text(str(option)) or ""
    aliases = FACET_OPTION_ALIASES.get(filter_name, {})
    return next(
        (target for alias, target in aliases.items() if alias.casefold() == cleaned.casefold()),
        cleaned,
    )


def _is_driver_version_mismatch(error: WebDriverException) -> bool:
    message = str(error).casefold()
    return (
        "session not created" in message
        and "only supports microsoft edge version" in message
        and "current browser version is" in message
    )


def _is_allowed_search_url(url: str) -> bool:
    parsed = urlparse(url)
    return parsed.scheme == "https" and parsed.hostname in ALLOWED_SEARCH_HOSTS


def _current_page_number(driver: webdriver.Edge) -> int | None:
    """Read CNKI's stable page state across domestic and overseas redraws."""

    try:
        hidden = driver.find_elements(By.ID, "curPageHid")
        if hidden:
            value = hidden[0].get_attribute("value") or ""
            if value.isdigit():
                return int(value)
        marks = driver.find_elements(By.CSS_SELECTOR, ".countPageMark")
        if marks and (match := re.search(r"\d+", marks[0].text or "")):
            return int(match.group())
    except StaleElementReferenceException:
        return None
    return None


def _current_page_size(driver: webdriver.Edge) -> int | None:
    try:
        controls = driver.find_elements(By.ID, "perPageDiv")
        if controls and (match := re.search(r"\d+", controls[0].text or "")):
            return int(match.group())
    except StaleElementReferenceException:
        return None
    return None


def _tag_text(row: Tag, selectors: tuple[str, ...]) -> str | None:
    for selector in selectors:
        element = row.select_one(selector)
        if element:
            value = _clean_text(element.get_text(" ", strip=True))
            if value:
                return value
    return None


def _tag_texts(row: Tag, selectors: tuple[str, ...]) -> list[str]:
    for selector in selectors:
        elements = row.select(selector)
        values = [
            value
            for element in elements
            if (value := _clean_text(element.get_text(" ", strip=True)))
        ]
        if values:
            return values
    return []


def _parse_number(value: str | None) -> int | None:
    if not value:
        return None
    match = re.search(r"[\d,]+", value)
    return int(match.group().replace(",", "")) if match else None


def _parse_date(value: str | None) -> date | None:
    if not value:
        return None
    match = re.search(r"(19|20)\d{2}(?:[-./年](\d{1,2})(?:[-./月](\d{1,2}))?)?", value)
    if not match:
        return None
    year = int(match.group(0)[:4])
    month = int(match.group(2) or 1)
    day = int(match.group(3) or 1)
    try:
        return date(year, month, day)
    except ValueError:
        return None


def _identifiers_from_url(url: str) -> tuple[str | None, str | None]:
    query = parse_qs(urlparse(url).query)
    database_code = next(
        (
            query[key][0].upper()
            for key in ("dbcode", "DbCode", "dbname")
            if query.get(key)
        ),
        None,
    )
    filename = next(
        (query[key][0] for key in ("filename", "fileName") if query.get(key)),
        None,
    )
    return database_code, filename


def _document_type(database_code: str | None, type_label: str | None) -> str:
    if database_code and database_code in DOCUMENT_TYPE_BY_DATABASE:
        return DOCUMENT_TYPE_BY_DATABASE[database_code]
    if type_label:
        for label, normalized in DOCUMENT_TYPE_BY_LABEL.items():
            if label in type_label:
                return normalized
    return "other"


def _fingerprint(
    title: str,
    authors: list[str],
    source_name: str | None,
    publication_date: date | None,
    document_type: str,
) -> str:
    value = "\x1f".join(
        [
            title,
            "\x1e".join(authors),
            source_name or "",
            publication_date.isoformat() if publication_date else "",
            document_type,
        ]
    )
    return hashlib.sha256(value.encode("utf-8")).hexdigest()[:24]


def parse_result_row(
    row: Tag, *, base_url: str, query: SearchQuery, search_rank: int
) -> PaperRecord | None:
    """Parse one result row independently so captured HTML can be regression-tested."""

    title_link = row.select_one("a.fz14, .name a, td.name a")
    if not title_link or not title_link.get("href"):
        return None
    for watermark in title_link.select(".hrc"):
        watermark.decompose()
    title = _clean_text(title_link.get_text("", strip=False))
    if not title:
        return None
    url = urljoin(base_url, str(title_link.get("href")))
    database_code = str(row.get("data-dbname", "")).upper().strip() or None
    filename = str(row.get("data-filename", "")).strip() or None
    url_database_code, url_filename = _identifiers_from_url(url)
    database_code = database_code or url_database_code
    filename = filename or url_filename
    type_label = _tag_text(row, ("td.data", ".data", ".type", "td.type"))
    document_type = _document_type(database_code, type_label)
    source_name = _tag_text(row, ("td.source a", ".source a", "td.source"))
    authors = _tag_texts(row, ("td.author a", ".author a"))
    if not authors:
        author_text = _tag_text(row, ("td.author", ".author"))
        authors = [
            part.strip()
            for part in re.split(r"[;,，；]", author_text or "")
            if part.strip()
        ]
    publication_text = _tag_text(row, ("td.date", ".date", "td.publishdate"))
    publication_date = _parse_date(publication_text)
    citation_count = _parse_number(
        _tag_text(row, ("td.quote", ".quote", "td.citation", ".citation"))
    )
    download_count = _parse_number(
        _tag_text(row, ("td.download", ".download", "td.downloadCount"))
    )
    fingerprint = _fingerprint(
        title, authors, source_name, publication_date, document_type
    )
    record_id = (
        f"cnki:{database_code.lower()}:{filename.lower()}"
        if database_code and filename
        else f"fingerprint:{fingerprint}"
    )
    source_ids = {"fingerprint": fingerprint}
    if database_code:
        source_ids["cnki_database_code"] = database_code
    if filename:
        source_ids["cnki_filename"] = filename

    return PaperRecord(
        record_id=record_id,
        source_ids=source_ids,
        document_type=document_type,
        document_type_label=type_label,
        title=title,
        authors=authors,
        source_name=source_name,
        journal_name=source_name if document_type == "journal_article" else None,
        degree_institution=(
            source_name if document_type.endswith("_dissertation") else None
        ),
        degree_level=(
            "doctoral"
            if document_type == "doctoral_dissertation"
            else "master"
            if document_type == "master_dissertation"
            else None
        ),
        publication_date=publication_date,
        publication_year=publication_date.year if publication_date else None,
        language="zh",
        citation_count=citation_count,
        download_count=download_count,
        abstract_status=AbstractStatus.NOT_REQUESTED,
        access_locations=[
            AccessLocation(
                status=AccessStatus.INSTITUTIONAL_ACCESS,
                url=url,
                resolver="cnki",
                is_open_access=None,
            )
        ],
        provenance=[
            Provenance(
                source="cnki",
                collection="expert_search",
                query_id=query.query_id,
                query_text=query.text,
                search_rank=search_rank,
                source_record_id=(
                    f"{database_code}:{filename}"
                    if database_code and filename
                    else fingerprint
                ),
                landing_page_url=url,
            )
        ],
        source_data={
            "database_code": database_code,
            "filename": filename,
            "publication_text": publication_text,
        },
    )


class CNKIAdapter(SourceAdapter):
    """Drive CNKI expert search and normalize visible metadata."""

    name = "cnki"

    def __init__(
        self,
        settings: CNKIBrowserSettings | None = None,
        *,
        driver: webdriver.Edge | None = None,
    ) -> None:
        self.settings = settings or CNKIBrowserSettings()
        self.driver = driver
        self._owns_driver = driver is None

    def _create_driver(self) -> webdriver.Edge:
        settings = self.settings
        settings.profile_dir.mkdir(parents=True, exist_ok=True)
        options = webdriver.EdgeOptions()
        if settings.headless:
            options.add_argument("--headless=new")
        options.add_argument(f"--user-data-dir={settings.profile_dir.resolve()}")
        options.add_argument("--no-first-run")
        options.add_argument("--no-default-browser-check")
        options.add_argument("--disable-features=msEdgeFirstRunExperience")
        options.add_argument("--disable-background-networking")
        options.add_argument("--disable-component-update")
        options.add_argument("--disable-blink-features=AutomationControlled")
        options.add_experimental_option("excludeSwitches", ["enable-automation"])
        options.add_experimental_option("useAutomationExtension", False)

        driver_path = (
            settings.driver_path.expanduser().resolve()
            if settings.driver_path is not None
            else None
        )
        if driver_path is None:
            driver = webdriver.Edge(options=options)
        elif not driver_path.is_file():
            LOGGER.warning(
                "Configured Edge WebDriver is missing (%s); falling back to "
                "Selenium Manager",
                driver_path,
            )
            driver = webdriver.Edge(options=options)
        else:
            try:
                driver = webdriver.Edge(
                    service=Service(str(driver_path)), options=options
                )
            except WebDriverException as error:
                if not _is_driver_version_mismatch(error):
                    raise
                LOGGER.warning(
                    "Configured Edge WebDriver no longer matches the installed Edge; "
                    "falling back to Selenium Manager"
                )
                driver = webdriver.Edge(options=options)
        driver.execute_cdp_cmd(
            "Page.addScriptToEvaluateOnNewDocument",
            {
                "source": (
                    "Object.defineProperty(navigator, 'webdriver', "
                    "{get: () => undefined})"
                )
            },
        )
        return driver

    def _get_driver(self) -> webdriver.Edge:
        if self.driver is None:
            self.driver = self._create_driver()
        return self.driver

    def close(self) -> None:
        if self.driver is not None and self._owns_driver:
            try:
                self.driver.quit()
            finally:
                self.driver = None
                self._cleanup_profile_cache()

    def _cleanup_profile_cache(self) -> None:
        profile_dir = self.settings.profile_dir.expanduser().resolve()
        for relative_path in PROFILE_CACHE_PATHS:
            target = (profile_dir / relative_path).resolve()
            if profile_dir not in target.parents:
                raise RuntimeError(f"refusing to clean outside profile directory: {target}")
            try:
                if target.is_dir():
                    shutil.rmtree(target)
                elif target.exists():
                    target.unlink()
            except OSError:
                continue

    def _wait_for_security_verification(self, driver: webdriver.Edge) -> None:
        if "verify" not in driver.current_url and driver.title != "安全验证":
            return
        if self.settings.headless:
            raise RuntimeError(
                "CNKI security verification requires an interactive browser; "
                "set headless to false"
            )
        WebDriverWait(
            driver,
            self.settings.verification_timeout_seconds,
            poll_frequency=1,
        ).until(
            lambda current: "verify" not in current.current_url
            and current.title != "安全验证"
        )

    def _open_search_page(self, driver: webdriver.Edge) -> None:
        portal = self.settings.portal
        if portal == "domestic":
            driver.get(DOMESTIC_EXPERT_SEARCH_URL)
            self._wait_for_security_verification(driver)
            return

        entry_url = OVERSEAS_HOME_URL if portal == "overseas" else AUTO_PORTAL_URL
        driver.get(entry_url)
        self._wait_for_security_verification(driver)
        if portal == "overseas":
            search_url = OVERSEAS_EXPERT_SEARCH_URL
        else:
            advanced = WebDriverWait(driver, 20).until(
                EC.presence_of_element_located((By.ID, "highSearch"))
            )
            search_url = advanced.get_attribute("href") or ""
            if not _is_allowed_search_url(search_url):
                raise RuntimeError(
                    f"CNKI returned an unexpected advanced-search URL: {search_url!r}"
                )
        driver.get(search_url)
        self._wait_for_security_verification(driver)

    def _submit_search(self, driver: webdriver.Edge, expression: str) -> None:
        self._open_search_page(driver)
        textarea_selector = "textarea.textarea-major.majorSearch, textarea.majorSearch"
        visible_textareas = [
            element
            for element in driver.find_elements(By.CSS_SELECTOR, textarea_selector)
            if element.is_displayed()
        ]
        if visible_textareas:
            textarea = visible_textareas[0]
        else:
            tab = WebDriverWait(driver, 10).until(
                EC.element_to_be_clickable(
                    (By.CSS_SELECTOR, ".search-classify-menu li[name='majorSearch']")
                )
            )
            tab.click()
            textarea = WebDriverWait(driver, 10).until(
                EC.visibility_of_element_located((By.CSS_SELECTOR, textarea_selector))
            )
        driver.execute_script(
            """
            const el = arguments[0];
            el.value = arguments[1];
            el.dispatchEvent(new Event('input', {bubbles: true}));
            el.dispatchEvent(new Event('change', {bubbles: true}));
            """,
            textarea,
            expression,
        )
        WebDriverWait(driver, 10).until(
            EC.element_to_be_clickable((By.CSS_SELECTOR, ".search-buttons .btn-search"))
        ).click()
        WebDriverWait(driver, self.settings.page_timeout_seconds).until(
            lambda current: current.find_elements(By.CSS_SELECTOR, ".fz14")
            or current.find_elements(By.CSS_SELECTOR, ".no-result")
            or "verify" in current.current_url
        )
        self._wait_for_security_verification(driver)

    def _apply_sort(self, driver: webdriver.Edge, query: SearchQuery) -> None:
        option = SORT_OPTIONS.get(query.sort_by)
        if option is None or query.sort_order not in option["directions"]:
            raise ValueError(
                f"unsupported CNKI sort: {query.sort_by}:{query.sort_order}"
            )
        sort_id = option["id"]
        wait = WebDriverWait(
            driver,
            15,
            ignored_exceptions=(StaleElementReferenceException,),
        )
        for _ in range(5):
            element = wait.until(EC.element_to_be_clickable((By.ID, sort_id)))
            try:
                classes = set((element.get_attribute("class") or "").upper().split())
                if "CUR" in classes and query.sort_order.upper() in classes:
                    return
                element.click()
                time.sleep(1.2)
            except StaleElementReferenceException:
                # Overseas CNKI redraws the sort toolbar after a facet change.
                # Re-locate it rather than retaining the detached DOM node.
                continue
        raise RuntimeError(f"unable to apply CNKI sort: {query.sort_by}:{query.sort_order}")

    def _set_page_size(self, driver: webdriver.Edge) -> None:
        wait = WebDriverWait(
            driver,
            8,
            ignored_exceptions=(StaleElementReferenceException,),
        )
        for _ in range(3):
            try:
                if _current_page_size(driver) == 50:
                    return
                wait.until(EC.element_to_be_clickable((By.ID, "perPageDiv"))).click()
                wait.until(
                    EC.element_to_be_clickable(
                        (By.CSS_SELECTOR, "li[data-val='50'] a")
                    )
                ).click()
                wait.until(lambda current: _current_page_size(current) == 50)
                return
            except (StaleElementReferenceException, TimeoutException, WebDriverException):
                continue

    def _find_facet_input(
        self, driver: webdriver.Edge, filter_name: str, groupid: str, option: str
    ) -> WebElement | None:
        requested = _normalize_facet_option(filter_name, option)
        elements = driver.find_elements(
            By.CSS_SELECTOR, f"dl[groupid='{groupid}'] input[type='checkbox']"
        )
        return next(
            (
                element
                for element in elements
                if (_clean_text(element.get_attribute("text")) or "").casefold()
                == requested.casefold()
            ),
            None,
        )

    def _advance_result_page(self, driver: webdriver.Edge) -> bool:
        old_page = _current_page_number(driver)
        first_rows = driver.find_elements(By.CSS_SELECTOR, "a.fz14")
        old_title = _clean_text(first_rows[0].text) if first_rows else None
        old_href = first_rows[0].get_attribute("href") if first_rows else None

        def changed(current: webdriver.Edge) -> bool:
            new_page = _current_page_number(current)
            if old_page is not None and new_page is not None:
                return new_page > old_page
            rows = current.find_elements(By.CSS_SELECTOR, "a.fz14")
            if not rows:
                return False
            return (
                _clean_text(rows[0].text) != old_title
                or rows[0].get_attribute("href") != old_href
            )

        for locator in ((By.ID, "PageNext"), (By.ID, "Page_next_top")):
            for _ in range(2):
                try:
                    button = WebDriverWait(
                        driver,
                        8,
                        ignored_exceptions=(StaleElementReferenceException,),
                    ).until(EC.element_to_be_clickable(locator))
                    if "disabled" in (button.get_attribute("class") or "").lower():
                        return False
                    driver.execute_script(
                        "arguments[0].scrollIntoView({block: 'center'});", button
                    )
                    button.click()
                    WebDriverWait(
                        driver,
                        min(self.settings.page_timeout_seconds, 15),
                        ignored_exceptions=(StaleElementReferenceException,),
                    ).until(changed)
                    self._wait_for_security_verification(driver)
                    return True
                except (StaleElementReferenceException, TimeoutException, WebDriverException):
                    continue
        return False

    def _apply_filters(self, driver: webdriver.Edge, filters: dict[str, Any]) -> None:
        allowed = set(FACET_GROUPS) | {"include_document_types"}
        unknown = set(filters) - allowed
        if unknown:
            raise ValueError(f"unsupported CNKI filters: {', '.join(sorted(unknown))}")
        for filter_name, facet in FACET_GROUPS.items():
            requested = filters.get(filter_name) or []
            if not isinstance(requested, list):
                raise TypeError(f"CNKI filter {filter_name} must be a list")
            for option in requested:
                groupid = facet["groupid"]
                WebDriverWait(driver, 15).until(
                    EC.presence_of_element_located(
                        (By.CSS_SELECTOR, f"dl[groupid='{groupid}']")
                    )
                )
                checkbox = self._find_facet_input(
                    driver, filter_name, groupid, str(option)
                )
                if checkbox is None:
                    available = sorted(
                        filter(
                            None,
                            (
                                _clean_text(element.get_attribute("text"))
                                for element in driver.find_elements(
                                    By.CSS_SELECTOR,
                                    f"dl[groupid='{groupid}'] input[type='checkbox']",
                                )
                            ),
                        )
                    )
                    raise ValueError(
                        f"CNKI {facet['label']} filter is unavailable: {option}; "
                        f"available options: {', '.join(available) or 'none'}"
                    )
                if not checkbox.is_selected():
                    anchor = checkbox.find_element(By.XPATH, "following-sibling::a[1]")
                    if not anchor.is_displayed():
                        expand_buttons = driver.find_elements(
                            By.CSS_SELECTOR, f"dl[groupid='{groupid}'] .resultlist > a.btn"
                        )
                        if not expand_buttons:
                            raise RuntimeError(f"unable to expand CNKI {facet['label']} filter")
                        expand_buttons[0].click()
                        WebDriverWait(driver, 5).until(lambda _, link=anchor: link.is_displayed())
                    old_first = driver.find_element(By.CSS_SELECTOR, "a.fz14")
                    old_href = old_first.get_attribute("href")
                    anchor.click()
                    WebDriverWait(
                        driver,
                        self.settings.page_timeout_seconds,
                        ignored_exceptions=(StaleElementReferenceException,),
                    ).until(
                        lambda current, first=old_first, href=old_href: "verify" in current.current_url
                        or EC.staleness_of(first)(current)
                        or (
                            current.find_elements(By.CSS_SELECTOR, "a.fz14")
                            and current.find_elements(By.CSS_SELECTOR, "a.fz14")[0]
                            .get_attribute("href")
                            != href
                        )
                    )
                    self._wait_for_security_verification(driver)

    def _collect_results(
        self, driver: webdriver.Edge, query: SearchQuery
    ) -> tuple[list[PaperRecord], int]:
        selected: list[PaperRecord] = []
        seen: set[str] = set()
        seen_pages: set[tuple[str, ...]] = set()
        scanned = 0
        include_types = set(query.filters.get("include_document_types") or [])

        while scanned < query.max_scan and len(selected) < query.limit:
            soup = BeautifulSoup(driver.page_source, "html.parser")
            rows = [link.find_parent("tr") for link in soup.select("a.fz14")]
            rows = [row for row in rows if isinstance(row, Tag)]
            if not rows:
                break
            page_signature = tuple(
                _clean_text(link.get_text("", strip=True)) or ""
                for link in soup.select("a.fz14")[:3]
            )
            if page_signature in seen_pages:
                break
            seen_pages.add(page_signature)
            for row in rows:
                if scanned >= query.max_scan or len(selected) >= query.limit:
                    break
                scanned += 1
                record = parse_result_row(
                    row,
                    base_url=driver.current_url,
                    query=query,
                    search_rank=scanned,
                )
                if record is None or record.record_id in seen:
                    continue
                seen.add(record.record_id)
                if include_types and record.document_type not in include_types:
                    continue
                selected.append(record)
            if len(selected) >= query.limit or scanned >= query.max_scan:
                break
            if not self._advance_result_page(driver):
                break
        return selected, scanned

    def _fetch_abstracts(
        self, driver: webdriver.Edge, records: list[PaperRecord], count: int
    ) -> list[PaperRecord]:
        output = list(records)
        selectors = (
            "#ChDivSummary",
            ".abstract-text",
            ".brief .abstract",
            "span.abstract-text",
        )
        for index, record in enumerate(output[:count]):
            url = record.provenance[0].landing_page_url
            if not url:
                output[index] = record.model_copy(
                    update={"abstract_status": AbstractStatus.UNAVAILABLE}
                )
                continue
            try:
                driver.get(url)
                self._wait_for_security_verification(driver)
                element = WebDriverWait(driver, self.settings.page_timeout_seconds).until(
                    lambda current: next(
                        (
                            found
                            for selector in selectors
                            for found in current.find_elements(By.CSS_SELECTOR, selector)
                            if found.is_displayed() and _clean_text(found.text)
                        ),
                        None,
                    )
                )
                abstract = _clean_text(element.text)
                output[index] = record.model_copy(
                    update={
                        "abstract": abstract,
                        "abstract_status": (
                            AbstractStatus.FETCHED
                            if abstract
                            else AbstractStatus.UNAVAILABLE
                        ),
                    }
                )
            except (TimeoutException, WebDriverException):
                output[index] = record.model_copy(
                    update={"abstract_status": AbstractStatus.UNAVAILABLE}
                )
        return output

    def search(self, query: SearchQuery) -> SearchBatch:
        started_at = datetime.now().astimezone()
        driver = self._get_driver()
        self._submit_search(driver, query.text)
        self._apply_filters(driver, query.filters)
        self._apply_sort(driver, query)
        self._set_page_size(driver)
        records, scanned = self._collect_results(driver, query)
        if query.abstract_limit:
            records = self._fetch_abstracts(driver, records, query.abstract_limit)
        return SearchBatch(
            source=self.name,
            query=query,
            started_at=started_at,
            finished_at=datetime.now().astimezone(),
            records=records,
            statistics={
                "scanned": scanned,
                "selected": len(records),
                "abstract_requested": min(query.abstract_limit, len(records)),
                "profile_dir": str(self.settings.profile_dir),
            },
        )
