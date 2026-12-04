use crate::model::{JudgmentClass, Link, Node, Origin, SourceRef, Status};
use crate::{DispositionKind, Graph, admission};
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
const VERSION: u32 = 2;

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
    pub blocking: bool,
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
            return self.require_current_format();
        }
        create_directory(&store.join("nodes"))?;
        create_directory(&store.join("links"))?;
        write_json(&marker, &Format { version: VERSION }, false)
    }

    pub fn load(&self) -> Result<Graph> {
        let store = self.root.join(STORE);
        check_directory(&store).context("open .sci-git (run sci-git init to create it)")?;
        validate_format(read_json(&store.join(FORMAT))?)?;
        for entry in fs::read_dir(&store)? {
            let entry = entry?;
            let name = entry.file_name();
            ensure!(
                matches!(name.to_str(), Some(FORMAT | "nodes" | "links")),
                "unexpected entry {}",
                entry.path().display()
            );
        }
        Graph::from_records(
            load_directory(&store.join("nodes"), |node: &Node| &node.id)?,
            load_directory(&store.join("links"), |link: &Link| &link.id)?,
        )
    }

    pub fn migrate(&self) -> Result<()> {
        self.load()?;
        let marker = self.root.join(STORE).join(FORMAT);
        let format: Format = read_json(&marker)?;
        if format.version != VERSION {
            write_json(&marker, &Format { version: VERSION }, true)?;
        }
        Ok(())
    }

    pub fn format_version(&self) -> Result<u32> {
        let format: Format = read_json(&self.root.join(STORE).join(FORMAT))?;
        Ok(format.version)
    }

    fn require_current_format(&self) -> Result<()> {
        ensure!(
            self.format_version()? == VERSION,
            "run sci-git migrate before writing format-1 records"
        );
        Ok(())
    }

    pub fn add_node(&self, node: &Node) -> Result<()> {
        let graph = self.load()?;
        self.require_current_format()?;
        graph.ensure_unused(&node.id)?;
        self.admit_node(node, &graph, None)?;
        admission::transition(None, Some(node), false)?;
        write_json(&self.record_path("nodes", &node.id), node, false)
    }

    pub fn update_node(
        &self,
        id: &str,
        reason: Option<String>,
        edit: impl FnOnce(&mut Node),
    ) -> Result<Node> {
        self.revise_node(id, reason, None, edit)
    }

    fn revise_node(
        &self,
        id: &str,
        reason: Option<String>,
        expected_constraint: Option<&Node>,
        edit: impl FnOnce(&mut Node),
    ) -> Result<Node> {
        let graph = self.load()?;
        self.require_current_format()?;
        let previous = graph
            .node(id)
            .with_context(|| format!("unknown node {id:?}"))?;
        if let Some(expected) = expected_constraint {
            ensure!(
                previous.judgment_class == Some(JudgmentClass::Constraint),
                "select a hard constraint"
            );
            ensure!(
                self.constraint_view(previous)? == *expected,
                "constraint changed; open it again before saving"
            );
        }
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
        let study_changed = (node.statement != previous.statement
            || node.scope != previous.scope
            || node.origin != previous.origin)
            && (node.status == Status::Accepted || previous.status == Status::Accepted);
        if status_changed || constraint_changed || study_changed {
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
        self.admit_node(&node, &graph, None)?;
        admission::transition(Some(previous), Some(&node), expected_constraint.is_some())?;
        write_json(&self.record_path("nodes", &node.id), &node, true)?;
        Ok(node)
    }

    pub fn revise_local_constraint(
        &self,
        expected: &Node,
        statement: String,
        scope: Option<String>,
        reason: String,
    ) -> Result<Node> {
        require_reason(Some(&reason))?;
        ensure!(
            expected.statement != statement || expected.scope != scope,
            "constraint is unchanged"
        );
        self.revise_node(&expected.id, Some(reason), Some(expected), |node| {
            node.statement = statement;
            node.scope = scope;
            node.status = Status::Proposed;
        })
    }

    pub fn confirm_local_constraint(&self, expected: &Node, reason: String) -> Result<Node> {
        require_reason(Some(&reason))?;
        self.require_current_format()?;
        let graph = self.load()?;
        let previous = graph.node(&expected.id).context("constraint is missing")?;
        ensure!(
            previous.judgment_class == Some(JudgmentClass::Constraint)
                && expected.status == Status::Proposed,
            "select a proposed hard constraint"
        );
        ensure!(
            self.constraint_view(previous)? == *expected,
            "constraint changed; open it again before confirming"
        );
        let mut node = previous.clone();
        node.status = Status::Accepted;
        node.decision_reason = Some(reason);
        self.admit_node(&node, &graph, None)?;
        admission::transition(Some(previous), Some(&node), true)?;
        let file = self.confirmation_path(&node.id)?;
        create_directory(
            file.parent()
                .and_then(Path::parent)
                .context("missing local sci-git directory")?,
        )?;
        // Write the confirmation first. It applies only to the exact accepted record.
        write_json(&file, &node, true)?;
        write_json(&self.record_path("nodes", &node.id), &node, true)?;
        Ok(node)
    }

    pub fn apply_local_confirmations(&self, graph: &mut Graph) -> Result<()> {
        let mut confirmed = std::collections::BTreeSet::new();
        for node in graph.nodes().filter(|node| node.binding()) {
            if self.confirmed_locally(node)? {
                confirmed.insert(node.id.clone());
            }
        }
        graph.keep_confirmed_constraints(|node| confirmed.contains(&node.id));
        Ok(())
    }

    fn constraint_view(&self, node: &Node) -> Result<Node> {
        let mut view = node.clone();
        if node.binding() && !self.confirmed_locally(node)? {
            view.status = Status::Proposed;
        }
        Ok(view)
    }

    fn confirmation_path(&self, id: &str) -> Result<PathBuf> {
        crate::model::validate_id(id)?;
        Ok(self
            .local_dir()?
            .join("constraint-confirmations")
            .join(format!("{id}.json")))
    }

    fn confirmed_locally(&self, node: &Node) -> Result<bool> {
        let file = self.confirmation_path(&node.id)?;
        Ok(regular_file(&file)? && read_json::<Node>(&file)? == *node)
    }

    pub fn add_link(&self, link: &Link) -> Result<()> {
        self.load()?.validate_new_link(link)?;
        self.require_current_format()?;
        self.admit_link(link, None)?;
        write_json(&self.record_path("links", &link.id), link, false)
    }

    pub fn cite(&self, id: &str, source: SourceRef) -> Result<Node> {
        self.update_node(id, None, |node| {
            if !node.sources.contains(&source) {
                node.sources.push(source);
            }
        })
    }

    pub(crate) fn check_citation_target(&self, id: &str, locator: Option<&str>) -> Result<()> {
        let graph = self.load()?;
        self.require_current_format()?;
        let node = graph
            .node(id)
            .with_context(|| format!("unknown node {id:?}"))?;
        admission::mutable(node, false)?;
        admission::locator(locator)
    }

    fn admit_node(&self, node: &Node, graph: &Graph, snapshot: Option<&str>) -> Result<()> {
        node.validate()?;
        admission::node(node, graph)?;
        let needs_location = node.origin == Some(Origin::Observation)
            || node.disposition.as_ref().is_some_and(|d| {
                d.kind == DispositionKind::Closed || d.kind == DispositionKind::Reopened
            });
        self.admit_sources(&node.sources, needs_location, snapshot)?;
        if let Some(trigger) = node
            .disposition
            .as_ref()
            .and_then(|d| d.trigger.as_deref())
            .and_then(|id| graph.node(id))
        {
            self.admit_sources(&trigger.sources, true, snapshot)
                .with_context(|| format!("check trigger {}", trigger.id))?;
        }
        Ok(())
    }

    fn admit_link(&self, link: &Link, snapshot: Option<&str>) -> Result<()> {
        admission::link(link)?;
        self.admit_sources(&link.sources, false, snapshot)
    }

    fn admit_sources(
        &self,
        sources: &[SourceRef],
        needs_location: bool,
        snapshot: Option<&str>,
    ) -> Result<()> {
        for source in sources {
            let SourceRef::Repository {
                path,
                commit,
                blob,
                verified,
                ..
            } = source
            else {
                continue;
            };
            if !(needs_location && admission::located(source)
                || *verified
                || commit.is_some()
                || blob.is_some())
            {
                continue;
            }
            let actual = if let Some(revision) = commit.as_deref().or(snapshot) {
                self.blob_at(revision, path)?
            } else {
                self.working_blob(path)?
            };
            ensure!(actual.is_some(), "cannot resolve local source {path:?}");
            ensure!(
                blob.is_none() || actual == *blob,
                "content hash does not match local source {path:?}"
            );
        }
        Ok(())
    }

    pub(crate) fn search_dir(&self) -> Result<PathBuf> {
        Ok(self.local_dir()?.join("search"))
    }

    fn local_dir(&self) -> Result<PathBuf> {
        let git_dir = git(&self.root, &["rev-parse", "--absolute-git-dir"])?;
        Ok(PathBuf::from(git_text(&git_dir)?).join("sci-git"))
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
        let listing = git(&self.root, &["ls-tree", "-r", "-z", &commit, "--", STORE])?;
        let mut files = Vec::new();
        for entry in std::str::from_utf8(&listing.stdout)?.split_terminator('\0') {
            let (metadata, path) = entry.split_once('\t').context("invalid Git tree listing")?;
            ensure!(
                metadata.starts_with("100644 blob ") || metadata.starts_with("100755 blob "),
                "{commit}:{path}: expected a regular record file"
            );
            let relative = path.strip_prefix(".sci-git/").unwrap_or_default();
            let record = relative.split_once('/').is_some_and(|(dir, file)| {
                matches!(dir, "nodes" | "links") && valid_record_name(file)
            });
            ensure!(
                relative == FORMAT || record,
                "{commit}:{path}: unexpected entry"
            );
            files.push(path);
        }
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

    pub fn verify_approval(&self, commit: &str, allowed_signers: &Path) -> Result<()> {
        use crate::model::validate_commit_id;
        validate_commit_id(commit)?;
        let signers = allowed_signers
            .canonicalize()
            .context("open independent SSH allowed signers file")?;
        ensure!(
            signers.is_file() && !signers.starts_with(&self.root),
            "allowed signers file must be outside the candidate working tree"
        );
        let object = git(&self.root, &["cat-file", "commit", commit])?;
        let ssh = String::from_utf8_lossy(&object.stdout)
            .lines()
            .take_while(|line| !line.is_empty())
            .any(|line| {
                matches!(
                    line,
                    "gpgsig -----BEGIN SSH SIGNATURE-----"
                        | "gpgsig-sha256 -----BEGIN SSH SIGNATURE-----"
                )
            });
        ensure!(ssh, "candidate {commit} has no SSH approval signature");
        let signers = signers
            .to_str()
            .context("allowed signers path must be UTF-8")?;
        let signers = signers.strip_prefix(r"\\?\").unwrap_or(signers);
        let ssh_keygen = if cfg!(windows) {
            std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .map(|path| path.join("System32/OpenSSH/ssh-keygen.exe"))
                .filter(|path| path.is_file())
        } else {
            None
        };
        let program = ssh_keygen
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or("ssh-keygen");
        git(
            &self.root,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &format!("gpg.ssh.program={program}"),
                "-c",
                "gpg.minTrustLevel=fully",
                "-c",
                &format!("gpg.ssh.allowedSignersFile={signers}"),
                "verify-commit",
                commit,
            ],
        )
        .context("verify candidate against the independent approval keys")?;
        Ok(())
    }

    pub fn review_changes(
        &self,
        base: &Graph,
        head: &Graph,
        approved: bool,
        notes: &mut Vec<ReviewNote>,
    ) {
        for change in base.diff(head, "base", "candidate").nodes {
            if let Err(error) = admission::transition(change.before, change.after, approved) {
                notes.push(ReviewNote {
                    record: change.id.into(),
                    source: None,
                    message: format!("{error:#}"),
                    blocking: true,
                });
            }
        }
        for node in head
            .nodes()
            .filter(|node| node.kind == crate::NodeKind::Claim)
        {
            let Some(previous) = base.node(&node.id) else {
                continue;
            };
            if previous.statement != node.statement
                || previous.scope != node.scope
                || previous.status != node.status
                || previous.origin != node.origin
                || previous
                    .sources
                    .iter()
                    .any(|source| !node.sources.contains(source))
            {
                continue;
            }
            if !base.relations(&node.id).eq(head.relations(&node.id))
                || !related_judgments(base, &node.id).eq(related_judgments(head, &node.id))
                || !base
                    .dispositions_for(&node.id)
                    .eq(head.dispositions_for(&node.id))
            {
                continue;
            }
            let added = node
                .sources
                .iter()
                .filter(|source| {
                    !previous.sources.contains(source)
                        && previous
                            .sources
                            .iter()
                            .any(|old| old.location() == source.location())
                })
                .count();
            if added > 0 {
                notes.push(ReviewNote { record: node.id.clone(), source: None, message: format!("{added} new reference(s) to the same source location(s); statement, scope and related judgments are unchanged. Review what expected and contrary results could change."), blocking: false });
            }
        }
    }

    pub fn review(&self, graph: &Graph, commit: Option<&str>, approved: bool) -> Vec<ReviewNote> {
        let mut notes = Vec::new();
        for node in graph.nodes() {
            if let Err(error) = self.admit_node(node, graph, commit) {
                notes.push(ReviewNote {
                    record: node.id.clone(),
                    source: None,
                    message: format!("{STORE}/nodes/{}.json: {error:#}", node.id),
                    blocking: true,
                });
            }
            if node.binding()
                && !approved
                && !(commit.is_none() && self.confirmed_locally(node).unwrap_or(false))
            {
                // The caller supplies approval separately; the on-disk author is informational.
                notes.push(ReviewNote {
                    record: node.id.clone(),
                    source: None,
                    message: if commit.is_none() {
                        "binding constraint requires confirmation in the TUI"
                    } else {
                        "binding constraint requires independent approval before use"
                    }
                    .into(),
                    blocking: true,
                });
            }
            if node.status == Status::Accepted
                && node.sources.is_empty()
                && node.disposition.is_none()
                && !graph.links().any(|link| {
                    (link.from == node.id && link.kind == crate::LinkKind::DependsOn)
                        || (link.to == node.id
                            && matches!(
                                link.kind,
                                crate::LinkKind::Supports | crate::LinkKind::Informs
                            ))
                })
            {
                notes.push(ReviewNote {
                    record: node.id.clone(),
                    source: None,
                    message: "accepted node has no cited source or supporting relation".into(),
                    blocking: false,
                });
            }
            self.review_sources(&node.id, &node.sources, commit, &mut notes);
        }
        for link in graph.links() {
            if let Err(error) = self.admit_link(link, commit) {
                notes.push(ReviewNote {
                    record: link.id.clone(),
                    source: None,
                    message: format!("{STORE}/links/{}.json: {error:#}", link.id),
                    blocking: true,
                });
            }
            if link.kind == crate::LinkKind::Challenges {
                notes.push(ReviewNote {
                    record: link.id.clone(),
                    source: None,
                    message: format!("{} challenges {}: {}", link.from, link.to, link.reason),
                    blocking: false,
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
                    blocking: false,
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
        matches!(format.version, 1 | VERSION),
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
        ensure!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(valid_record_name),
            "{}: unexpected entry",
            path.display()
        );
        let record: T = read_json(&path)?;
        ensure!(
            path.file_stem().is_some_and(|name| name == id(&record)),
            "{}: filename does not match record ID {:?}",
            path.display(),
            id(&record)
        );
        records.push(record);
    }
    Ok(records)
}

fn valid_record_name(file: &str) -> bool {
    file.strip_suffix(".json")
        .is_some_and(|id| crate::model::validate_id(id).is_ok())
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
        .env("GIT_NO_REPLACE_OBJECTS", "1")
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

fn related_judgments<'a>(
    graph: &'a Graph,
    id: &'a str,
) -> impl Iterator<Item = (&'a Link, &'a Node)> {
    graph.relations(id).filter_map(move |link| {
        let other = if link.from == id {
            &link.to
        } else {
            &link.from
        };
        let judgment = graph
            .node(other)
            .filter(|node| node.kind == crate::NodeKind::Judgment)?;
        Some((link, judgment))
    })
}
