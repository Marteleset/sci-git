from __future__ import annotations

from unittest.mock import Mock, call, patch

from bs4 import BeautifulSoup
from selenium.common.exceptions import WebDriverException

from sci_git_search.models import AccessStatus, SearchQuery
from sci_git_search.sources.cnki import (
    SORT_OPTIONS,
    CNKIAdapter,
    CNKIBrowserSettings,
    _current_page_number,
    _current_page_size,
    _is_allowed_search_url,
    _normalize_facet_option,
    parse_result_row,
)


def test_cnki_accepts_cross_source_date_sort_alias() -> None:
    assert SORT_OPTIONS["date"] == SORT_OPTIONS["publication_time"]


def test_cnki_reads_page_state_from_stable_controls() -> None:
    driver = Mock()
    current_page = Mock()
    current_page.get_attribute.return_value = "3"
    page_size = Mock()
    page_size.text = "50"
    driver.find_elements.side_effect = lambda by, value: {
        "curPageHid": [current_page],
        "perPageDiv": [page_size],
    }.get(value, [])

    assert _current_page_number(driver) == 3
    assert _current_page_size(driver) == 50


def test_cnki_source_category_aliases_match_visible_labels() -> None:
    assert _normalize_facet_option("source_categories", "EI来源期刊") == "EI"
    assert _normalize_facet_option("source_categories", "ei收录期刊") == "EI"
    assert _normalize_facet_option("source_categories", "CSCD") == "CSCD"


def test_cnki_search_url_allowlist() -> None:
    assert _is_allowed_search_url("https://kns.cnki.net/starter/advanced")
    assert _is_allowed_search_url(
        "https://oversea.cnki.net/kns8s/advsearch?language=en"
    )
    assert not _is_allowed_search_url("http://oversea.cnki.net/kns8s/advsearch")
    assert not _is_allowed_search_url("https://example.com/advanced")


def test_stale_edge_driver_falls_back_to_selenium_manager(tmp_path) -> None:
    driver_path = tmp_path / "msedgedriver.exe"
    driver_path.touch()
    managed_driver = Mock()
    mismatch = WebDriverException(
        "session not created: This version of Microsoft Edge WebDriver only supports "
        "Microsoft Edge version 150; Current browser version is 153"
    )
    adapter = CNKIAdapter(
        CNKIBrowserSettings(driver_path=driver_path, profile_dir=tmp_path / "profile")
    )

    with patch(
        "sci_git_search.sources.cnki.webdriver.Edge",
        side_effect=[mismatch, managed_driver],
    ) as edge:
        assert adapter._create_driver() is managed_driver

    assert edge.call_count == 2
    assert "service" in edge.call_args_list[0].kwargs
    assert edge.call_args_list[1] == call(options=edge.call_args_list[0].kwargs["options"])
    managed_driver.execute_cdp_cmd.assert_called_once()


def test_missing_edge_driver_falls_back_to_selenium_manager(tmp_path) -> None:
    managed_driver = Mock()
    adapter = CNKIAdapter(
        CNKIBrowserSettings(
            driver_path=tmp_path / "missing.exe", profile_dir=tmp_path / "profile"
        )
    )

    with patch(
        "sci_git_search.sources.cnki.webdriver.Edge", return_value=managed_driver
    ) as edge:
        assert adapter._create_driver() is managed_driver

    edge.assert_called_once()
    assert "service" not in edge.call_args.kwargs
    managed_driver.execute_cdp_cmd.assert_called_once()


def test_cnki_result_row_normalizes_to_schema_v3() -> None:
    html = """
    <tr data-dbname="CJFQ" data-filename="TEST202601001">
      <td class="name"><a class="fz14" href="/kcms/detail/detail.aspx?dbcode=CJFQ&amp;filename=TEST202601001">主动配电网<em>拓扑辨识</em></a></td>
      <td class="author"><a>张三</a><a>李四</a></td>
      <td class="source"><a>电力系统自动化</a></td>
      <td class="date">2026-03-15</td>
      <td class="data">期刊</td>
      <td class="quote">被引 12</td>
      <td class="download">下载 34</td>
    </tr>
    """
    row = BeautifulSoup(html, "html.parser").find("tr")
    query = SearchQuery(query_id="cn-q", name="中文", text="SU='拓扑辨识'")
    record = parse_result_row(
        row,
        base_url="https://kns.cnki.net/kns8s/defaultresult/index",
        query=query,
        search_rank=1,
    )
    assert record is not None
    assert record.record_id == "cnki:cjfq:test202601001"
    assert record.title == "主动配电网拓扑辨识"
    assert record.document_type == "journal_article"
    assert record.authors == ["张三", "李四"]
    assert record.publication_year == 2026
    assert record.citation_count == 12
    assert record.access_locations[0].status == AccessStatus.INSTITUTIONAL_ACCESS


def test_cnki_overseas_row_removes_watermark_and_maps_journal_type() -> None:
    html = """
    <tr>
      <td class="name">
        <a class="fz14 inline" href="https://oversea.cnki.net/kcms2/article/abstract?v=x">
          Study <span class="hrc">版权</span>and high\u2062-frequency oscillation
        </a>
      </td>
      <td class="author"><a>Author One</a></td>
      <td class="source"><a>Example Journal</a></td>
      <td class="date">2026-09-15</td>
      <td class="data">Journals</td>
    </tr>
    """
    row = BeautifulSoup(html, "html.parser").find("tr")
    query = SearchQuery(query_id="overseas", name="Overseas", text="SU='oscillation'")

    record = parse_result_row(
        row,
        base_url="https://oversea.cnki.net/kns8s/defaultresult/index",
        query=query,
        search_rank=1,
    )

    assert record is not None
    assert record.title == "Study and high-frequency oscillation"
    assert record.document_type == "journal_article"
    assert record.journal_name == "Example Journal"
