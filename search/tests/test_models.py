from __future__ import annotations

import pytest
from pydantic import ValidationError

from sci_git_search.models import (
    AbstractStatus,
    PaperRecord,
    Provenance,
    SearchQuery,
)


def provenance() -> Provenance:
    return Provenance(
        source="test",
        collection="fixture",
        query_id="q1",
        query_text="query",
        search_rank=1,
    )


def test_paper_normalizes_doi_and_abstract_status() -> None:
    record = PaperRecord(
        record_id="test:1",
        doi="https://doi.org/10.1000/ABC",
        title="A paper",
        abstract="Text",
        provenance=[provenance()],
    )
    assert record.schema_version == 3
    assert record.doi == "10.1000/abc"
    assert record.abstract_status == AbstractStatus.FETCHED


def test_query_rejects_incoherent_limits() -> None:
    with pytest.raises(ValidationError, match="max_scan"):
        SearchQuery(query_id="q", name="q", text="q", limit=20, max_scan=10)
