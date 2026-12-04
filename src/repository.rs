use crate::Graph;
use crate::model::{JudgmentClass, Link, Node, SourceRef, Status};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::NamedTempFile;

const STORE: &str = ".sci-git";
const FORMAT: &str = "format.json";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Format {
    version: u32,
}

pub struct Repository {
    root: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct ReviewNote {
    pub record: String,
    pub source: Option<String>,
    pub message: String,
}

impl Repository {
    pub fn discover(start: &Path) -> Result<Self> {
        let output = git(start, &["rev-parse", "--show-toplevel"])
            .context("sci-git requires an existing Git working tree")?;
        let root = PathBuf::from(git_text(&output)?);
        Ok(Self {
            root: root.canonicalize()?,
        })
    }

    pub fn init(&self) -> Result<()> {
        let store = self.root.join(STORE);
        create_directory(&store)?;
        let marker = store.join(FORMAT);
        if regular_file(&marker)? {
            self.load()?;
            return Ok(());
        }
        create_directory(&store.join("nodes"))?;
        create_directory(&store.join("links"))?;
        write_json(&marker, &Format { version: VERSION }, false)
    }

    pub fn load(&self) -> Result<Graph> {
        let store = self.root.join(STORE);
        check_directory(&store).context("open .sci-git (run sci-git init to create it)")?;
        validate_format(read_json(&store.join(FORMAT))?)?;
        Graph::from_records(
            load_directory(&store.join("nodes"), |node: &Node| &node.id)?,
            load_directory(&store.join("links"), |link: &Link| &link.id)?,
        )
    }

    pub fn add_node(&self, node: &Node) -> Result<()> {
        node.validate()?;
        if node.status != Status::Proposed {
            require_reason(node.decision_reason.as_deref())?;
        }
        self.load()?.ensure_unused(&node.id)?;
        write_json(&self.record_path("nodes", &node.id), node, false)
    }

    pub fn update_node(
        &self,
        id: &str,
        reason: Option<String>,
        edit: impl FnOnce(&mut Node),
    ) -> Result<Node> {
        let graph = self.load()?;
        let previous = graph
            .node(id)
            .with_context(|| format!("unknown node {id:?}"))?;
        let mut node = previous.clone();
        edit(&mut node);
        node.validate()?;
        ensure!(
            node.id == id && node.kind == previous.kind,
            "a revision keeps the same ID and node kind"
        );
        let status_changed = node.status != previous.status;
        let constraint_changed = [node.judgment_class, previous.judgment_class]
            .contains(&Some(JudgmentClass::Constraint))
            && (node.statement != previous.statement
                || node.scope != previous.scope
                || node.judgment_class != previous.judgment_class);
        if status_changed || constraint_changed {
            require_reason(reason.as_deref())?;
        }
        node.decision_reason = if status_changed {
            reason.clone()
        } else {
            previous.decision_reason.clone()
        };
        if node == *previous && reason.is_none() {
            return Ok(node);
        }
        node.revision_reason = if status_changed {
            None
        } else {
            reason.or_else(|| previous.revision_reason.clone())
        };
        write_json(&self.record_path("nodes", &node.id), &node, true)?;
        Ok(node)
    }

    pub fn add_link(&self, link: &Link) -> Result<()> {
        self.load()?.validate_new_link(link)?;
        write_json(&self.record_path("links", &link.id), link, false)
    }

    pub fn cite(&self, id: &str, source: SourceRef) -> Result<Node> {
        self.update_node(id, None, |node| {
            if !node.sources.contains(&source) {
                node.sources.push(source);
            }
        })
    }

    pub(crate) fn search_dir(&self) -> Result<PathBuf> {
        let git_dir = git(&self.root, &["rev-parse", "--absolute-git-dir"])?;
        Ok(PathBuf::from(git_text(&git_dir)?)
            .join("sci-git")
            .join("search"))
    }

    pub(crate) fn search_evidence(
        &self,
        value: &impl Serialize,
        locator: Option<String>,
    ) -> Result<SourceRef> {
        let mut child = Command::new("git")
            .args(["hash-object", "--stdin"])
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("run git hash-object")?;
        child
            .stdin
            .take()
            .context("open git hash-object input")?
            .write_all(&serde_json::to_vec(value)?)?;
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "git hash-object: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let key = git_text(&output)?;
        let parent = self.root.join("evidence");
        create_directory(&parent)?;
        let path = format!("evidence/search/{key}.json");
        let file = self.root.join(&path);
        create_directory(&parent.join("search"))?;
        if regular_file(&file)? {
            let existing: serde_json::Value = read_json(&file)?;
            ensure!(
                existing == serde_json::to_value(value)?,
                "evidence already exists with different contents: {path}"
            );
        } else {
            write_json(&file, value, false)?;
        }
        let blob = self.working_blob(&path)?;
        Ok(SourceRef::Repository {
            path,
            commit: None,
            blob,
            locator,
            verified: false,
        })
    }

    fn record_path(&self, directory: &str, id: &str) -> PathBuf {
        self.root
            .join(STORE)
            .join(directory)
            .join(format!("{id}.json"))
    }

    pub fn load_at(&self, reference: &str) -> Result<(String, Graph)> {
        let revision = git(
            &self.root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .with_context(|| format!("resolve Git ref {reference:?}"))?;
        let commit = git_text(&revision)?.to_owned();
        let listing = git(
            &self.root,
            &["ls-tree", "-r", "--name-only", "-z", &commit, "--", STORE],
        )?;
        let files: Vec<_> = std::str::from_utf8(&listing.stdout)?
            .split_terminator('\0')
            .collect();
        if files.is_empty() {
            return Ok((commit, Graph::default()));
        }
        let format = format!("{STORE}/{FORMAT}");
        ensure!(
            files.contains(&format.as_str()),
            "{commit}: missing {format}"
        );
        validate_format(self.read_at(&commit, &format)?)?;
        let read_directory = |directory: &str| {
            let prefix = format!("{STORE}/{directory}/");
            files
                .iter()
                .filter(|file| file.starts_with(&prefix) && file.ends_with(".json"))
                .copied()
                .collect::<Vec<_>>()
        };
        let nodes = read_directory("nodes")
            .into_iter()
            .map(|file| {
                let node: Node = self.read_at(&commit, file)?;
                ensure!(
                    file == format!("{STORE}/nodes/{}.json", node.id),
                    "{file}: filename does not match node ID {:?}",
                    node.id
                );
                Ok(node)
            })
            .collect::<Result<Vec<_>>>()?;
        let links = read_directory("links")
            .into_iter()
            .map(|file| {
                let link: Link = self.read_at(&commit, file)?;
                ensure!(
                    file == format!("{STORE}/links/{}.json", link.id),
                    "{file}: filename does not match relation ID {:?}",
                    link.id
                );
                Ok(link)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((commit, Graph::from_records(nodes, links)?))
    }

    fn read_at<T: DeserializeOwned>(&self, commit: &str, file: &str) -> Result<T> {
        let path = format!("{commit}:{file}");
        let output = git(&self.root, &["cat-file", "blob", &path])?;
        serde_json::from_slice(&output.stdout).with_context(|| format!("parse {path}"))
    }

    pub fn review(&self, graph: &Graph, commit: Option<&str>) -> Vec<ReviewNote> {
        let mut notes = Vec::new();
        for node in graph.nodes() {
            if node.status != Status::Proposed
                && node
                    .decision_reason
                    .as_deref()
                    .is_none_or(|reason| reason.trim().is_empty())
            {
                notes.push(ReviewNote {
                    record: node.id.clone(),
                    source: None,
                    message: format!("{} node has no recorded decision reason", node.status),
                });
            }
            if node.status == Status::Accepted
                && node.sources.is_empty()
                && !graph.links().any(|link| {
                    link.to == node.id
                        && matches!(
                            link.kind,
                            crate::LinkKind::Supports | crate::LinkKind::Informs
                        )
                })
            {
                notes.push(ReviewNote {
                    record: node.id.clone(),
                    source: None,
                    message: "accepted node has no cited source or supporting relation".into(),
                });
            }
            self.review_sources(&node.id, &node.sources, commit, &mut notes);
        }
        for link in graph.links() {
            if link.kind == crate::LinkKind::Challenges {
                notes.push(ReviewNote {
                    record: link.id.clone(),
                    source: None,
                    message: format!("{} challenges {}: {}", link.from, link.to, link.reason),
                });
            }
            self.review_sources(&link.id, &link.sources, commit, &mut notes);
        }
        notes
    }

    fn review_sources(
        &self,
        id: &str,
        sources: &[SourceRef],
        snapshot: Option<&str>,
        notes: &mut Vec<ReviewNote>,
    ) {
        for source in sources {
            let mut add = |message: String| {
                notes.push(ReviewNote {
                    record: id.to_owned(),
                    source: Some(source.to_string()),
                    message,
                })
            };
            if !source.verified() {
                add("source is pending verification".into());
            }
            if let SourceRef::Repository {
                path, commit, blob, ..
            } = source
            {
                let result = self.review_path(path, commit.as_deref(), blob.as_deref(), snapshot);
                match result {
                    Ok(messages) => messages.into_iter().for_each(add),
                    Err(error) => add(format!("source lookup failed: {error:#}")),
                }
            }
        }
    }

    fn review_path(
        &self,
        path: &str,
        pinned_commit: Option<&str>,
        pinned_blob: Option<&str>,
        snapshot: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut messages = Vec::new();
        let historical = if let Some(commit) = pinned_commit {
            let blob = self.blob_at(commit, path)?;
            if blob.is_none() {
                messages.push(format!("source is missing at pinned commit {commit}"));
            }
            if let (Some(expected), Some(actual)) = (pinned_blob, blob.as_deref())
                && expected != actual
            {
                messages.push("pinned commit and pinned blob identify different content".into());
            }
            blob
        } else {
            None
        };
        let current = match snapshot {
            Some(commit) => self.blob_at(commit, path)?,
            None => self.working_blob(path)?,
        };
        match (pinned_blob.or(historical.as_deref()), current.as_deref()) {
            (_, None) => messages.push("source is absent from the selected snapshot".into()),
            (Some(expected), Some(actual)) if expected != actual => messages.push(
                "source content has changed from the pinned evidence; review applicability".into(),
            ),
            _ => {}
        }
        Ok(messages)
    }

    fn blob_at(&self, commit: &str, path: &str) -> Result<Option<String>> {
        let output = git(
            &self.root,
            &["ls-tree", "-z", commit, "--", &format!(":(literal){path}")],
        )?;
        let Some((entry, _)) = std::str::from_utf8(&output.stdout)?.split_once('\t') else {
            return Ok(None);
        };
        let fields: Vec<_> = entry.split_whitespace().collect();
        Ok(match fields.as_slice() {
            ["100644" | "100755", "blob", hash] => Some((*hash).to_owned()),
            _ => None,
        })
    }

    fn working_blob(&self, path: &str) -> Result<Option<String>> {
        let candidate = match self.root.join(path).canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            candidate.starts_with(&self.root),
            "source path leaves the Git working tree"
        );
        if !candidate.is_file() {
            return Ok(None);
        }
        let output = git(&self.root, &["hash-object", "--", path])?;
        Ok(Some(git_text(&output)?.to_owned()))
    }
}

fn require_reason(reason: Option<&str>) -> Result<()> {
    ensure!(
        reason.is_some_and(|reason| !reason.trim().is_empty()),
        "record a reason for the decision or change (--reason)"
    );
    Ok(())
}

fn validate_format(format: Format) -> Result<()> {
    ensure!(
        format.version == VERSION,
        "unsupported .sci-git format version {} (expected {VERSION})",
        format.version
    );
    Ok(())
}

fn regular_file(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => bail!("{} must be a regular file", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

fn check_directory(path: &Path) -> Result<()> {
    ensure!(
        path.symlink_metadata()
            .with_context(|| format!("inspect {}", path.display()))?
            .is_dir(),
        "{} must be a directory",
        path.display()
    );
    Ok(())
}

pub(crate) fn create_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => check_directory(path),
        Err(error) => Err(error).with_context(|| format!("create {}", path.display())),
    }
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(regular_file(path)?, "missing {}", path.display());
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))
}

fn load_directory<T: DeserializeOwned>(path: &Path, id: impl Fn(&T) -> &str) -> Result<Vec<T>> {
    // Git omits empty directories when restoring a checkout.
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => bail!("{} must be a directory", path.display()),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    }
    let mut records = Vec::new();
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let record: T = read_json(&path)?;
            ensure!(
                path.file_stem().is_some_and(|name| name == id(&record)),
                "{}: filename does not match record ID {:?}",
                path.display(),
                id(&record)
            );
            records.push(record);
        }
    }
    Ok(records)
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize, replace: bool) -> Result<()> {
    let directory = path
        .parent()
        .context("record path has no parent directory")?;
    create_directory(directory)?;
    let mut file = NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    }
    .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn git(root: &Path, arguments: &[&str]) -> Result<Output> {
    let output = Command::new("git")
        .current_dir(root)
        .args(arguments)
        .output()
        .context("run git")?;
    ensure!(
        output.status.success(),
        "git {}: {}",
        arguments[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}

fn git_text(output: &Output) -> Result<&str> {
    Ok(std::str::from_utf8(&output.stdout)?.trim_end_matches(['\r', '\n']))
}
