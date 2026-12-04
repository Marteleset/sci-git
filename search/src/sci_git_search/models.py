"""Canonical schema shared by every literature source adapter."""

from __future__ import annotations

import re
from datetime import date, datetime
from enum import StrEnum
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

SCHEMA_VERSION = 3


class StrictModel(BaseModel):
    """Reject accidental schema drift while allowing source data in explicit fields."""

    model_config = ConfigDict(
        extra="forbid", str_strip_whitespace=True, validate_assignment=True
    )


class AbstractStatus(StrEnum):
    FETCHED = "fetched"
    NOT_REQUESTED = "not_requested"
    UNAVAILABLE = "unavailable"


class AccessStatus(StrEnum):
    OPEN_PDF = "open_pdf"
    REPOSITORY_COPY = "repository_copy"
    PUBLISHER_FREE = "publisher_free"
    INSTITUTIONAL_ACCESS = "institutional_access"
    DOCUMENT_DELIVERY = "document_delivery"
    ABSTRACT_ONLY = "abstract_only"
    UNAVAILABLE = "unavailable"


class AccessLocation(StrictModel):
    """A discovered access route; it does not imply permission to redistribute content."""

    status: AccessStatus
    url: str
    resolver: str
    checked_at: datetime = Field(default_factory=lambda: datetime.now().astimezone())
    version: str | None = None
    license: str | None = None
    is_open_access: bool | None = None
    direct_pdf: bool = False


class Provenance(StrictModel):
    """Where, when, and under which query a record was observed."""

    source: str
    collection: str
    query_id: str
    query_text: str
    retrieved_at: datetime = Field(default_factory=lambda: datetime.now().astimezone())
    search_rank: int = Field(ge=1)
    source_record_id: str | None = None
    landing_page_url: str | None = None


class PaperRecord(StrictModel):
    """Canonical source-neutral literature record (schema v3)."""

    schema_version: Literal[3] = SCHEMA_VERSION
    record_id: str
    source_ids: dict[str, str] = Field(default_factory=dict)
    doi: str | None = None
    document_type: str = "other"
    document_type_label: str | None = None
    title: str
    authors: list[str] = Field(default_factory=list)
    source_name: str | None = None
    journal_name: str | None = None
    degree_institution: str | None = None
    degree_level: str | None = None
    publication_date: date | None = None
    publication_year: int | None = Field(default=None, ge=1000, le=3000)
    language: str | None = None
    citation_count: int | None = Field(default=None, ge=0)
    download_count: int | None = Field(default=None, ge=0)
    abstract: str | None = None
    abstract_status: AbstractStatus = AbstractStatus.NOT_REQUESTED
    access_locations: list[AccessLocation] = Field(default_factory=list)
    provenance: list[Provenance] = Field(min_length=1)
    keywords: list[str] = Field(default_factory=list)
    topics: list[str] = Field(default_factory=list)
    source_data: dict[str, Any] = Field(default_factory=dict)

    @field_validator("doi", mode="before")
    @classmethod
    def normalize_doi(cls, value: Any) -> str | None:
        if value is None:
            return None
        normalized = str(value).strip()
        normalized = re.sub(
            r"^https?://(?:dx\.)?doi\.org/", "", normalized, flags=re.IGNORECASE
        )
        normalized = re.sub(r"^doi:\s*", "", normalized, flags=re.IGNORECASE)
        return normalized.lower() or None

    @field_validator("title")
    @classmethod
    def title_must_not_be_empty(cls, value: str) -> str:
        if not value:
            raise ValueError("title must not be empty")
        return value

    @model_validator(mode="after")
    def keep_abstract_status_consistent(self) -> PaperRecord:
        if self.abstract and self.abstract_status != AbstractStatus.FETCHED:
            self.abstract_status = AbstractStatus.FETCHED
        if not self.abstract and self.abstract_status == AbstractStatus.FETCHED:
            raise ValueError("abstract_status cannot be fetched when abstract is empty")
        return self


class SearchQuery(StrictModel):
    """Source-neutral execution limits plus source-specific filter values."""

    query_id: str
    name: str
    text: str
    limit: int = Field(default=50, ge=1, le=10_000)
    max_scan: int = Field(default=200, ge=1, le=100_000)
    abstract_limit: int = Field(default=0, ge=0, le=10_000)
    sort_by: str = "relevance"
    sort_order: Literal["asc", "desc"] = "desc"
    filters: dict[str, Any] = Field(default_factory=dict)

    @model_validator(mode="after")
    def validate_limits(self) -> SearchQuery:
        if self.max_scan < self.limit:
            raise ValueError("max_scan must be greater than or equal to limit")
        if self.abstract_limit > self.limit:
            raise ValueError("abstract_limit cannot exceed limit")
        return self


class SearchBatch(StrictModel):
    """One adapter execution, including records and reproducibility metadata."""

    schema_version: Literal[3] = SCHEMA_VERSION
    source: str
    query: SearchQuery
    started_at: datetime
    finished_at: datetime
    records: list[PaperRecord]
    statistics: dict[str, Any] = Field(default_factory=dict)
