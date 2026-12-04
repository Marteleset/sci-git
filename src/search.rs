use crate::model::validate_id;
use crate::repository::{create_directory, read_json, write_json};
use crate::{Node, Repository};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Partial,
    Failed,
}

impl std::fmt::Display for Status {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Failed => "failed",
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Query {
    pub source: String,
    pub query: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SearchError {
    pub source: String,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub query_text: String,
    pub query_id: String,
    pub retrieved_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_page_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Paper {
    pub record_id: String,
    pub title: String,
    pub doi: Option<String>,
    #[serde(default)]
    pub source_ids: BTreeMap<String, String>,
    #[serde(default)]
    pub authors: Vec<String>,
    pub publication_year: Option<u16>,
    pub abstract_status: Option<String>,
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    #[serde(default)]
    pub provenance: Vec<Provenance>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Results {
    pub started_at: String,
    pub finished_at: String,
    pub status: Status,
    pub queries: Vec<Query>,
    pub errors: Vec<SearchError>,
    pub records: Vec<Paper>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Run {
    pub schema_version: u32,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<LegacyOrigin>,
    #[serde(flatten)]
    pub results: Results,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LegacyOrigin {
    job_id: String,
    run_id: String,
}

impl Run {
    pub fn new(id: String, node: Option<String>, results: Results) -> Self {
        Self {
            schema_version: VERSION,
            id,
            node,
            origin: None,
            results,
        }
    }

    pub fn import(id: String, node: Option<String>, directory: &Path) -> Result<Self> {
        let manifest: LegacyManifest = read_json(&directory.join("manifest.json"))?;
        ensure!(
            manifest.schema_version == 1,
            "unsupported RSworks manifest version {}",
            manifest.schema_version
        );
        let path = directory.join("records.jsonl");
        let file = File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let mut records = Vec::new();
        for (index, line) in BufReader::new(file).lines().enumerate() {
            let line = line?;
            if !line.trim().is_empty() {
                records.push(
                    serde_json::from_str(&line)
                        .with_context(|| format!("{} line {}", path.display(), index + 1))?,
                );
            }
        }
        ensure!(
            records.len() == manifest.record_count,
            "RSworks manifest expects {} records, found {}",
            manifest.record_count,
            records.len()
        );
        let queries = manifest
            .job
            .sources
            .into_iter()
            .filter_map(|(source, query)| query.map(|query| (source, query)))
            .map(|(source, query)| {
                let query = query
                    .query
                    .or(query.expression)
                    .with_context(|| format!("missing query for {source}"))?;
                Ok(Query { source, query })
            })
            .collect::<Result<_>>()?;
        let mut run = Self::new(
            id,
            node,
            Results {
                started_at: manifest.started_at,
                finished_at: manifest.finished_at,
                status: manifest.status,
                errors: manifest.errors,
                queries,
                records,
            },
        );
        run.origin = Some(LegacyOrigin {
            job_id: manifest.job.job_id,
            run_id: manifest.run_id,
        });
        Ok(run)
    }

    pub fn store(&self, repo: &Repository) -> Result<()> {
        validate_id(&self.id)?;
        ensure!(
            self.results
                .records
                .iter()
                .all(|paper| !paper.record_id.is_empty() && !paper.title.trim().is_empty()),
            "search records require an ID and title"
        );
        let directory = repo.search_dir()?;
        create_directory(
            directory
                .parent()
                .context("search directory has no parent")?,
        )?;
        write_json(&directory.join(format!("{}.json", self.id)), self, false)
    }

    pub fn load(repo: &Repository, id: &str) -> Result<Self> {
        validate_id(id)?;
        let path = repo.search_dir()?.join(format!("{id}.json"));
        let run: Self = read_json(&path).with_context(|| format!("open search run {id:?}"))?;
        ensure!(
            run.schema_version == VERSION && run.id == id,
            "invalid local search record {id:?}"
        );
        Ok(run)
    }

    pub fn cite(
        &self,
        repo: &Repository,
        node: &str,
        record: &str,
        locator: Option<String>,
    ) -> Result<Node> {
        ensure!(repo.load()?.node(node).is_some(), "unknown node {node:?}");
        let mut matches = self
            .results
            .records
            .iter()
            .filter(|paper| paper.record_id == record);
        let paper = matches
            .next()
            .with_context(|| format!("unknown paper {record:?} in search run {}", self.id))?;
        ensure!(
            matches.next().is_none(),
            "ambiguous paper ID {record:?} in search run {}",
            self.id
        );
        let evidence = Evidence {
            schema_version: VERSION,
            run_id: &self.id,
            status: self.results.status,
            origin: &self.origin,
            retrieved_at: &self.results.finished_at,
            record_id: &paper.record_id,
            title: &paper.title,
            doi: &paper.doi,
            sources: &paper.source_ids,
            provenance: &paper.provenance,
        };
        let source = repo.search_evidence(&evidence, locator)?;
        repo.cite(node, source)
    }
}

#[derive(Serialize)]
struct Evidence<'a> {
    schema_version: u32,
    run_id: &'a str,
    status: Status,
    origin: &'a Option<LegacyOrigin>,
    retrieved_at: &'a str,
    record_id: &'a str,
    title: &'a str,
    doi: &'a Option<String>,
    sources: &'a BTreeMap<String, String>,
    provenance: &'a [Provenance],
}

#[derive(Deserialize)]
struct LegacyManifest {
    schema_version: u32,
    job: LegacyJob,
    run_id: String,
    status: Status,
    started_at: String,
    finished_at: String,
    record_count: usize,
    errors: Vec<SearchError>,
}

#[derive(Deserialize)]
struct LegacyJob {
    job_id: String,
    sources: BTreeMap<String, Option<LegacyQuery>>,
}

#[derive(Deserialize)]
struct LegacyQuery {
    query: Option<String>,
    expression: Option<String>,
}
