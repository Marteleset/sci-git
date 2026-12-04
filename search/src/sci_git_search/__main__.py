"""Run the provider request sent by sci-git over stdin."""

from __future__ import annotations

import json
import os
import sys
from contextlib import redirect_stdout
from datetime import UTC, datetime
from pathlib import Path
from typing import Literal

import yaml
from pydantic import Field

from sci_git_search.models import SearchQuery, StrictModel
from sci_git_search.sources.base import SourceAdapter
from sci_git_search.sources.cnki import CNKIAdapter, CNKIBrowserSettings
from sci_git_search.sources.openalex import API_KEY_ENV, OpenAlexAdapter

Source = Literal["openalex", "cnki"]


class Request(StrictModel):
    id: str
    source: list[Source] = Field(min_length=1)
    query: str
    limit: int
    abstracts: int
    runtime_config: Path | None


class OpenAlexSettings(StrictModel):
    timeout_seconds: int = Field(default=30, ge=1, le=300)
    max_retries: int = Field(default=5, ge=0, le=20)


class Runtime(StrictModel):
    openalex: OpenAlexSettings = Field(default_factory=OpenAlexSettings)
    cnki: CNKIBrowserSettings = Field(default_factory=CNKIBrowserSettings)


def adapter_for(source: Source, runtime: Runtime) -> SourceAdapter:
    if source == "openalex":
        return OpenAlexAdapter.from_environment(**runtime.openalex.model_dump())
    return CNKIAdapter(runtime.cnki)


def error_message(error: Exception) -> str:
    message = str(error) or type(error).__name__
    secret = os.environ.get(API_KEY_ENV, "").strip()
    return message.replace(secret, "[redacted]") if secret else message


def run(request: Request, runtime: Runtime) -> dict:
    started_at = datetime.now(UTC).isoformat()
    queries = []
    errors = []
    papers = []
    for source in dict.fromkeys(request.source):
        queries.append({"source": source, "query": request.query})
        try:
            query = SearchQuery(
                query_id=f"{request.id}:{source}",
                name=request.id,
                text=request.query,
                limit=request.limit,
                max_scan=max(request.limit, 200),
                abstract_limit=request.abstracts if source == "cnki" else 0,
            )
            with adapter_for(source, runtime) as adapter:
                batch = adapter.search(query)
                papers.extend(paper.model_dump(mode="json") for paper in batch.records)
        except Exception as error:  # noqa: BLE001 - isolate failures at the provider boundary
            errors.append({"source": source, "message": error_message(error)})

    status = "completed"
    if errors:
        status = "failed" if len(errors) == len(queries) and not papers else "partial"
    return {
        "started_at": started_at,
        "finished_at": datetime.now(UTC).isoformat(),
        "status": status,
        "queries": queries,
        "errors": errors,
        "records": papers,
    }


def main() -> int:
    try:
        request = Request.model_validate_json(sys.stdin.read())
        runtime = Runtime()
        if request.runtime_config is not None:
            with request.runtime_config.open(encoding="utf-8") as stream:
                raw = yaml.safe_load(stream)
            runtime = Runtime.model_validate({} if raw is None else raw)
        with redirect_stdout(sys.stderr):
            result = run(request, runtime)
    except (OSError, ValueError, yaml.YAMLError) as error:
        print(f"sci-git-search: {error_message(error)}", file=sys.stderr)
        return 1

    json.dump(result, sys.stdout, ensure_ascii=False)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
