"""Interface implemented by each metadata provider."""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Self

from sci_git_search.models import SearchBatch, SearchQuery


class SourceAdapter(ABC):
    """A source retrieves metadata and returns canonical schema-v3 records."""

    name: str

    @abstractmethod
    def search(self, query: SearchQuery) -> SearchBatch:
        """Execute one query without bypassing authentication or access controls."""

    def close(self) -> None:
        """Release source-specific resources."""

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()
