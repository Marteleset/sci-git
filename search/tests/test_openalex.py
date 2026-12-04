from __future__ import annotations

from typing import Any, ClassVar

from sci_git_search.models import AccessStatus, SearchQuery
from sci_git_search.sources.openalex import OpenAlexAdapter


class FakeResponse:
    status_code = 200
    headers: ClassVar[dict[str, str]] = {
        "X-RateLimit-Limit": "10000",
        "X-RateLimit-Remaining": "9999",
        "X-RateLimit-Reset": "100",
    }
    text = ""

    def json(self) -> dict[str, Any]:
        return {
            "meta": {"count": 1, "next_cursor": None, "cost_usd": 0.001},
            "results": [
                {
                    "id": "https://openalex.org/W123",
                    "doi": "https://doi.org/10.1000/TEST",
                    "title": "Active distribution networks",
                    "type": "article",
                    "publication_date": "2026-01-02",
                    "publication_year": 2026,
                    "language": "en",
                    "cited_by_count": 3,
                    "authorships": [
                        {"author": {"display_name": "Ada Researcher"}}
                    ],
                    "primary_location": {
                        "landing_page_url": "https://publisher.example/article",
                        "source": {"display_name": "Grid Journal", "type": "journal"},
                    },
                    "best_oa_location": {
                        "landing_page_url": "https://repo.example/item",
                        "pdf_url": "https://repo.example/item.pdf",
                        "is_oa": True,
                        "version": "acceptedVersion",
                        "license": "cc-by",
                        "source": {"type": "repository"},
                    },
                    "abstract_inverted_index": {"Useful": [0], "work": [1]},
                    "topics": [{"display_name": "Distribution Networks"}],
                    "keywords": [{"display_name": "Topology"}],
                }
            ],
        }


class FakeSession:
    def __init__(self) -> None:
        self.headers: dict[str, str] = {}
        self.last_params: dict[str, Any] | None = None

    def get(self, _url: str, *, params: dict[str, Any], timeout: int) -> FakeResponse:
        self.last_params = params
        assert timeout == 30
        return FakeResponse()


def test_openalex_search_uses_current_parameters_and_schema() -> None:
    session = FakeSession()
    adapter = OpenAlexAdapter("key", session=session)  # type: ignore[arg-type]
    query = SearchQuery(
        query_id="oa-q",
        name="OpenAlex",
        text="distribution network",
        limit=1,
        max_scan=1,
        filters={"languages": ["en"]},
    )
    batch = adapter.search(query)
    assert session.last_params is not None
    assert session.last_params["per_page"] == 1
    assert "per-page" not in session.last_params
    assert session.last_params["api_key"] == "key"
    assert len(batch.records) == 1
    record = batch.records[0]
    assert record.schema_version == 3
    assert record.doi == "10.1000/test"
    assert record.journal_name == "Grid Journal"
    assert record.access_locations[0].status == AccessStatus.OPEN_PDF
