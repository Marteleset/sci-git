from datetime import UTC, datetime

from sci_git_search import __main__ as worker
from sci_git_search.models import PaperRecord, Provenance, SearchBatch, SearchQuery
from sci_git_search.sources.base import SourceAdapter


class OnePaper(SourceAdapter):
    name = "openalex"

    def search(self, query: SearchQuery) -> SearchBatch:
        now = datetime.now(UTC)
        assert query.limit == 5
        return SearchBatch(
            source=self.name,
            query=query,
            started_at=now,
            finished_at=now,
            records=[
                PaperRecord(
                    record_id="openalex:W1",
                    title="Inverter current limiting",
                    provenance=[
                        Provenance(
                            source=self.name,
                            collection="works",
                            query_id=query.query_id,
                            query_text=query.text,
                            search_rank=1,
                        )
                    ],
                ),
            ],
        )


def test_partial_run_keeps_papers_and_redacts_the_provider_key(monkeypatch) -> None:
    monkeypatch.setenv("OPENALEX_API_KEY", "fixture-secret")

    def adapter(source, _runtime):
        if source == "openalex":
            return OnePaper()
        raise RuntimeError("provider error includes fixture-secret")

    monkeypatch.setattr(worker, "adapter_for", adapter)
    request = worker.Request(
        id="search-fixture",
        source=["openalex", "cnki", "openalex"],
        query="限流",
        limit=5,
        abstracts=0,
        runtime_config=None,
    )
    result = worker.run(request, worker.Runtime())
    assert result["status"] == "partial"
    assert [query["source"] for query in result["queries"]] == ["openalex", "cnki"]
    assert result["records"][0]["provenance"][0]["query_text"] == "限流"
    assert result["errors"] == [{"source": "cnki", "message": "provider error includes [redacted]"}]
