"""OpenAlex adapter using the current API, cursor pagination, and schema v3."""

from __future__ import annotations

import os
import re
import time
from datetime import datetime
from typing import Any

import requests

from sci_git_search.models import (
    AbstractStatus,
    AccessLocation,
    AccessStatus,
    PaperRecord,
    Provenance,
    SearchBatch,
    SearchQuery,
)
from sci_git_search.sources.base import SourceAdapter

API_URL = "https://api.openalex.org/works"
API_KEY_ENV = "OPENALEX_API_KEY"

SORT_FIELDS = {
    "relevance": "relevance_score",
    "publication_time": "publication_date",
    "citation_count": "cited_by_count",
}

FILTER_FIELDS = {
    "from_publication_date": "from_publication_date",
    "to_publication_date": "to_publication_date",
    "publication_year": "publication_year",
    "document_types": "type",
    "languages": "language",
    "open_access": "is_oa",
    "has_abstract": "has_abstract",
    "source_ids": "primary_location.source.id",
    "topic_ids": "topics.id",
    "institution_country_codes": "institutions.country_code",
}


class OpenAlexAPIError(RuntimeError):
    """Raised when OpenAlex cannot return a valid response."""


def _short_id(value: Any) -> str | None:
    if not isinstance(value, str) or not value:
        return None
    return value.rsplit("/", 1)[-1]


def _abstract_from_index(index: Any) -> str | None:
    if not isinstance(index, dict) or not index:
        return None
    positioned: list[tuple[int, str]] = []
    for word, positions in index.items():
        if not isinstance(word, str) or not isinstance(positions, list):
            return None
        for position in positions:
            if isinstance(position, bool) or not isinstance(position, int) or position < 0:
                return None
            positioned.append((position, word))
    positioned.sort(key=lambda item: item[0])
    return " ".join(word for _, word in positioned) or None


def _normalized_document_type(work_type: Any, source_type: Any) -> str:
    if work_type == "article" and source_type == "journal":
        return "journal_article"
    if work_type == "article" and source_type == "conference":
        return "conference_paper"
    if isinstance(work_type, str) and work_type:
        return work_type.replace("-", "_")
    return "other"


def _access_status(location: dict[str, Any]) -> AccessStatus:
    source = location.get("source") or {}
    source_type = source.get("type")
    if location.get("pdf_url"):
        return AccessStatus.OPEN_PDF
    if source_type in {"repository", "preprint"}:
        return AccessStatus.REPOSITORY_COPY
    if location.get("is_oa"):
        return AccessStatus.PUBLISHER_FREE
    return AccessStatus.INSTITUTIONAL_ACCESS


def _access_locations(work: dict[str, Any]) -> list[AccessLocation]:
    locations: list[dict[str, Any]] = []
    for value in [work.get("best_oa_location"), *(work.get("locations") or [])]:
        if isinstance(value, dict):
            locations.append(value)

    output: list[AccessLocation] = []
    seen: set[str] = set()
    for location in locations:
        pdf_url = location.get("pdf_url")
        landing_url = location.get("landing_page_url")
        url = pdf_url or landing_url
        if not isinstance(url, str) or not url or url in seen:
            continue
        seen.add(url)
        output.append(
            AccessLocation(
                status=_access_status(location),
                url=url,
                resolver="openalex",
                version=location.get("version"),
                license=location.get("license"),
                is_open_access=location.get("is_oa"),
                direct_pdf=bool(pdf_url),
            )
        )
    return output


class OpenAlexAdapter(SourceAdapter):
    """Search OpenAlex while retaining source IDs and access provenance."""

    name = "openalex"

    def __init__(
        self,
        api_key: str,
        *,
        timeout_seconds: int = 30,
        max_retries: int = 5,
        session: requests.Session | None = None,
    ) -> None:
        if not api_key.strip():
            raise ValueError("OpenAlex API key must not be empty")
        self.api_key = api_key.strip()
        self.timeout_seconds = timeout_seconds
        self.max_retries = max_retries
        self.session = session or requests.Session()
        self._owns_session = session is None
        self.session.headers.update(
            {
                "Accept": "application/json",
                "User-Agent": "literature-agent/0.1 (+metadata-search)",
            }
        )

    @classmethod
    def from_environment(cls, **kwargs: Any) -> OpenAlexAdapter:
        api_key = os.environ.get(API_KEY_ENV, "").strip()
        if not api_key:
            raise RuntimeError(f"missing environment variable {API_KEY_ENV}")
        return cls(api_key, **kwargs)

    def close(self) -> None:
        if self._owns_session:
            self.session.close()

    def _build_filter(self, filters: dict[str, Any]) -> str | None:
        unknown = set(filters) - set(FILTER_FIELDS) - {
            "exclude_retracted",
            "exclude_paratext",
            "minimum_citation_count",
        }
        if unknown:
            raise ValueError(f"unsupported OpenAlex filters: {', '.join(sorted(unknown))}")

        parts: list[str] = []
        for key, api_field in FILTER_FIELDS.items():
            value = filters.get(key)
            if value is None or value == []:
                continue
            if isinstance(value, bool):
                rendered = str(value).lower()
            elif isinstance(value, list):
                rendered = "|".join(str(item) for item in value)
            else:
                rendered = str(value)
            parts.append(f"{api_field}:{rendered}")
        if filters.get("exclude_retracted", True):
            parts.append("is_retracted:false")
        if filters.get("exclude_paratext", True):
            parts.append("is_paratext:false")
        minimum_citations = filters.get("minimum_citation_count")
        if minimum_citations is not None:
            if not isinstance(minimum_citations, int) or minimum_citations < 0:
                raise ValueError("minimum_citation_count must be a non-negative integer")
            parts.append(f"cited_by_count:>{minimum_citations - 1}")
        return ",".join(parts) or None

    def _request_page(self, params: dict[str, Any]) -> requests.Response:
        for attempt in range(self.max_retries + 1):
            try:
                response = self.session.get(
                    API_URL, params=params, timeout=self.timeout_seconds
                )
            except (requests.Timeout, requests.ConnectionError) as error:
                if attempt >= self.max_retries:
                    raise OpenAlexAPIError(
                        f"OpenAlex request failed after {attempt + 1} attempts: "
                        f"{type(error).__name__}"
                    ) from None
                time.sleep(2**attempt)
                continue

            if response.status_code == 200:
                return response
            if (response.status_code == 429 or response.status_code >= 500) and (
                attempt < self.max_retries
            ):
                retry_after = response.headers.get("Retry-After")
                try:
                    delay = float(retry_after) if retry_after else 2**attempt
                except ValueError:
                    delay = 2**attempt
                time.sleep(min(delay, 60))
                continue
            detail = response.text.strip().replace("\n", " ")[:500]
            raise OpenAlexAPIError(
                f"OpenAlex returned HTTP {response.status_code}"
                + (f": {detail}" if detail else "")
            )
        raise AssertionError("unreachable retry state")

    def _normalize_work(
        self, work: dict[str, Any], query: SearchQuery, rank: int
    ) -> PaperRecord:
        openalex_id = _short_id(work.get("id"))
        if not openalex_id or not re.fullmatch(r"W\d+", openalex_id):
            raise ValueError("OpenAlex work is missing a valid work ID")

        authors = [
            author["author"]["display_name"]
            for author in work.get("authorships") or []
            if isinstance(author, dict)
            and isinstance(author.get("author"), dict)
            and author["author"].get("display_name")
        ]
        primary_location = work.get("primary_location") or {}
        primary_source = primary_location.get("source") or {}
        source_name = primary_source.get("display_name")
        source_type = primary_source.get("type")
        abstract = _abstract_from_index(work.get("abstract_inverted_index"))
        doi = work.get("doi")
        title = work.get("title") or work.get("display_name")
        if not title:
            raise ValueError(f"OpenAlex work {openalex_id} is missing a title")

        external_ids: dict[str, str] = {"openalex": openalex_id}
        for key, value in (work.get("ids") or {}).items():
            if isinstance(value, str) and value:
                external_ids[key] = value

        topic_names = [
            item["display_name"]
            for item in work.get("topics") or []
            if isinstance(item, dict) and item.get("display_name")
        ]
        keyword_names = [
            item["display_name"]
            for item in work.get("keywords") or []
            if isinstance(item, dict) and item.get("display_name")
        ]
        landing_url = primary_location.get("landing_page_url") or work.get("id")

        return PaperRecord(
            record_id=f"openalex:{openalex_id}",
            source_ids=external_ids,
            doi=doi,
            document_type=_normalized_document_type(work.get("type"), source_type),
            document_type_label=work.get("type"),
            title=title,
            authors=authors,
            source_name=source_name,
            journal_name=source_name if source_type == "journal" else None,
            publication_date=work.get("publication_date"),
            publication_year=work.get("publication_year"),
            language=work.get("language"),
            citation_count=work.get("cited_by_count"),
            abstract=abstract,
            abstract_status=(
                AbstractStatus.FETCHED if abstract else AbstractStatus.UNAVAILABLE
            ),
            access_locations=_access_locations(work),
            provenance=[
                Provenance(
                    source=self.name,
                    collection="works_search",
                    query_id=query.query_id,
                    query_text=query.text,
                    search_rank=rank,
                    source_record_id=openalex_id,
                    landing_page_url=landing_url,
                )
            ],
            keywords=keyword_names,
            topics=topic_names,
            source_data={
                "primary_topic_id": _short_id(
                    (work.get("primary_topic") or {}).get("id")
                ),
                "referenced_works": [
                    item
                    for value in work.get("referenced_works") or []
                    if (item := _short_id(value))
                ],
                "related_works": [
                    item
                    for value in work.get("related_works") or []
                    if (item := _short_id(value))
                ],
                "is_retracted": work.get("is_retracted"),
                "open_access": work.get("open_access"),
            },
        )

    def search(self, query: SearchQuery) -> SearchBatch:
        if query.sort_by not in SORT_FIELDS:
            raise ValueError(f"unsupported OpenAlex sort: {query.sort_by}")
        started_at = datetime.now().astimezone()
        selected: list[PaperRecord] = []
        seen_ids: set[str] = set()
        cursor: str | None = "*"
        scanned = 0
        request_count = 0
        available: int | None = None
        cost_usd = 0.0
        rate_limit: dict[str, str | None] = {}

        while cursor and scanned < query.max_scan and len(selected) < query.limit:
            page_size = min(100, query.max_scan - scanned)
            params: dict[str, Any] = {
                "api_key": self.api_key,
                "search": query.text,
                "sort": f"{SORT_FIELDS[query.sort_by]}:{query.sort_order}",
                "per_page": page_size,
                "cursor": cursor,
            }
            filter_expression = self._build_filter(query.filters)
            if filter_expression:
                params["filter"] = filter_expression
            response = self._request_page(params)
            request_count += 1
            try:
                payload = response.json()
            except requests.JSONDecodeError as error:
                raise OpenAlexAPIError("OpenAlex returned invalid JSON") from error
            meta = payload.get("meta")
            results = payload.get("results")
            if not isinstance(meta, dict) or not isinstance(results, list):
                raise OpenAlexAPIError("OpenAlex response is missing meta or results")

            if available is None and isinstance(meta.get("count"), int):
                available = meta["count"]
            if isinstance(meta.get("cost_usd"), (int, float)):
                cost_usd += float(meta["cost_usd"])
            rate_limit = {
                "limit": response.headers.get("X-RateLimit-Limit"),
                "remaining": response.headers.get("X-RateLimit-Remaining"),
                "reset_seconds": response.headers.get("X-RateLimit-Reset"),
            }
            if not results:
                break

            for work in results:
                if scanned >= query.max_scan or len(selected) >= query.limit:
                    break
                scanned += 1
                if not isinstance(work, dict):
                    continue
                identifier = _short_id(work.get("id"))
                if not identifier or identifier in seen_ids:
                    continue
                seen_ids.add(identifier)
                selected.append(self._normalize_work(work, query, scanned))
            next_cursor = meta.get("next_cursor")
            cursor = next_cursor if isinstance(next_cursor, str) and next_cursor else None

        return SearchBatch(
            source=self.name,
            query=query,
            started_at=started_at,
            finished_at=datetime.now().astimezone(),
            records=selected,
            statistics={
                "available": available,
                "scanned": scanned,
                "selected": len(selected),
                "request_count": request_count,
                "cost_usd": round(cost_usd, 6),
                "rate_limit": rate_limit,
            },
        )
