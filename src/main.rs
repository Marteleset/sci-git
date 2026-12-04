mod quick;
mod text;
mod tui;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use sci_git::{
    ContextMode, Disposition, DispositionKind, JudgmentClass, Link, LinkKind, Node, NodeKind,
    Origin, Repository, SourceRef, Status,
    search::{self, Run},
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
};

#[derive(Parser)]
#[command(version, about)]
struct App {
    /// Emit structured JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Read a Git ref instead of the working tree (read commands only).
    #[arg(long, global = true, value_name = "REF")]
    at: Option<String>,
    /// Verify the selected commit with an independent SSH allowed signers file.
    #[arg(long, global = true, requires = "at")]
    allowed_signers: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Initialize sci-git in the current Git worktree.
    Init,
    /// Upgrade the local format marker; keep existing records for review.
    Migrate,
    /// Capture a proposed claim or judgment and print its new ID.
    Note {
        statement: String,
        #[arg(long)]
        judgment: bool,
    },
    /// Record a challenge from one node to another and print its new ID.
    Challenge {
        from: String,
        to: String,
        #[arg(long)]
        reason: String,
    },
    /// Attach an evidence reference to a node.
    Cite {
        id: String,
        #[arg(required_unless_present = "run", conflicts_with = "run")]
        source: Option<String>,
        /// Cite a paper from a local search run.
        #[arg(long, requires = "record")]
        run: Option<String>,
        #[arg(long, requires = "run")]
        record: Option<String>,
        /// Page, figure, equation, time interval or other source location.
        #[arg(long)]
        loc: Option<String>,
    },
    /// Run and inspect local literature searches.
    Search {
        #[command(subcommand)]
        action: SearchAction,
    },
    /// Record a claim or judgment. New nodes are proposed by default.
    Add {
        #[arg(value_parser = keyword::<NodeKind>, value_name = "claim|judgment")]
        kind: NodeKind,
        id: String,
        statement: String,
        #[command(flatten)]
        fields: NodeFields,
    },
    /// Revise a node. Its ID and kind stay fixed.
    Edit {
        id: String,
        #[arg(long)]
        statement: Option<String>,
        /// Remove the judgment class.
        #[arg(long, conflicts_with = "class")]
        clear_class: bool,
        /// Replace the existing source list with the supplied sources.
        #[arg(long)]
        replace_sources: bool,
        #[command(flatten)]
        fields: NodeFields,
    },
    /// Record why two nodes are related; direction is FROM to TO.
    Link {
        id: String,
        from: String,
        #[arg(value_parser = keyword::<LinkKind>, value_name = "RELATION")]
        kind: LinkKind,
        to: String,
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        sources: SourceArgs,
    },
    /// Record a scoped closure, deferral or reopening judgment.
    Disposition(DispositionArgs),
    /// Show one node by ID.
    Show { id: String },
    /// Search IDs, statements and scopes.
    Find {
        #[arg(default_value = "")]
        query: String,
        #[arg(long, value_parser = keyword::<Status>)]
        status: Option<Status>,
    },
    /// Trace a node's evidence, challenges and dependencies.
    Trace {
        id: String,
        #[command(flatten)]
        budget: Budget,
    },
    /// Build a bounded handoff from an ID or search term.
    Context {
        #[arg(default_value = "")]
        query: String,
        /// Filter search matches by status before following relations.
        #[arg(long, value_parser = keyword::<Status>)]
        status: Option<Status>,
        /// Include unresolved challenges and proposed leads beyond the matches.
        #[arg(long)]
        explore: bool,
        #[command(flatten)]
        budget: Budget,
    },
    /// Compare two committed research snapshots by record ID.
    Diff { from: String, to: String },
    /// Check structure and report scientific items to review.
    Check {
        /// Compare transitions against an independently selected baseline.
        #[arg(long, value_name = "REF")]
        base: Option<String>,
    },
    /// Browse claims, judgments, open questions and challenges in the terminal.
    Tui,
}

#[derive(Args)]
struct DispositionArgs {
    #[arg(value_parser = keyword::<DispositionKind>)]
    kind: DispositionKind,
    target: String,
    id: String,
    statement: String,
    #[arg(long)]
    reason: String,
    #[arg(long)]
    scope: Option<String>,
    #[arg(long)]
    previous: Option<String>,
    #[arg(long)]
    trigger: Option<String>,
    #[arg(long)]
    residual: Option<String>,
    #[arg(long)]
    reopen_when: Option<String>,
    #[arg(long)]
    loc: Option<String>,
    #[command(flatten)]
    sources: SourceArgs,
}

#[derive(Subcommand)]
enum SearchAction {
    /// Run a query against the selected sources and save their results locally.
    Run {
        /// Search source; repeat to query multiple sources.
        #[arg(long, value_enum, default_value = "openalex")]
        source: Vec<Provider>,
        /// Search text, or an expert-search expression for CNKI.
        #[arg(long)]
        query: String,
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=10_000))]
        limit: u32,
        /// Maximum number of CNKI abstracts to collect.
        #[arg(long, default_value_t = 0)]
        abstracts: u32,
        /// Optional local YAML with OpenAlex and CNKI settings.
        #[arg(long)]
        runtime_config: Option<PathBuf>,
    },
    /// Import an existing RSworks directory containing manifest.json and records.jsonl.
    Import {
        directory: PathBuf,
        #[arg(long)]
        node: Option<String>,
    },
    /// Show a local run and its paper IDs.
    Show { id: String },
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Openalex,
    Cnki,
}

#[derive(Serialize)]
struct SearchRequest {
    id: String,
    source: Vec<Provider>,
    query: String,
    limit: u32,
    abstracts: u32,
    runtime_config: Option<PathBuf>,
}

#[derive(Args, Default)]
struct NodeFields {
    /// Applicable conditions (an empty value clears the scope on edit).
    #[arg(long)]
    scope: Option<String>,
    #[arg(long, value_parser = keyword::<Status>)]
    status: Option<Status>,
    /// Claim origin: observation, inference or conjecture.
    #[arg(long, value_parser = keyword::<Origin>)]
    origin: Option<Origin>,
    /// Class of judgment: constraint, preference or experience.
    #[arg(long, value_parser = keyword::<JudgmentClass>)]
    class: Option<JudgmentClass>,
    /// Author (an empty value clears the author on edit).
    #[arg(long)]
    author: Option<String>,
    /// Reason for a decision or revision.
    #[arg(long)]
    reason: Option<String>,
    #[command(flatten)]
    sources: SourceArgs,
}

#[derive(Args, Default)]
struct SourceArgs {
    /// Repository-relative path or external URI, initially pending verification.
    #[arg(long = "source", value_name = "PATH_OR_URI")]
    locations: Vec<String>,
    /// JSON source reference with optional locator and Git pin. Repeatable.
    #[arg(long = "source-json", value_name = "JSON", value_parser = source_json)]
    detailed: Vec<SourceRef>,
}

impl SourceArgs {
    fn into_sources(self) -> Vec<SourceRef> {
        self.locations
            .into_iter()
            .map(SourceRef::from_location)
            .chain(self.detailed)
            .collect()
    }
}

#[derive(Args)]
struct Budget {
    /// Maximum number of relation steps.
    #[arg(long, default_value_t = 2)]
    depth: usize,
    /// Maximum number of nodes.
    #[arg(long, default_value_t = 12)]
    limit: usize,
}

fn keyword<T: DeserializeOwned>(value: &str) -> std::result::Result<T, String> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|error| error.to_string())
}

fn source_json(value: &str) -> std::result::Result<SourceRef, String> {
    serde_json::from_str(value).map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    match run(App::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("sci-git: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(app: App) -> Result<()> {
    let repository = Repository::discover(&env::current_dir()?)?;
    let output = Output { json: app.json };
    match app.command {
        Action::Note {
            statement,
            judgment,
        } => {
            working_tree_only(&app.at)?;
            let kind = if judgment {
                NodeKind::Judgment
            } else {
                NodeKind::Claim
            };
            let node = quick::note(&repository, kind, statement)?;
            output.id(&node, &node.id)
        }
        Action::Challenge { from, to, reason } => {
            working_tree_only(&app.at)?;
            let link = Link {
                id: quick::new_id("challenge")?,
                from,
                to,
                reason,
                kind: LinkKind::Challenges,
                sources: Vec::new(),
            };
            repository.add_link(&link)?;
            output.id(&link, &link.id)
        }
        Action::Cite {
            id,
            source,
            run,
            record,
            loc,
        } => {
            working_tree_only(&app.at)?;
            let node = if let Some(source) = source {
                repository.cite(&id, SourceRef::from_location(source).with_locator(loc))?
            } else {
                let run = Run::load(&repository, &run.context("missing search run ID")?)?;
                run.cite(&repository, &id, &record.context("missing paper ID")?, loc)?
            };
            output.id(&node, &node.id)
        }
        Action::Search { action } => {
            ensure!(
                app.at.is_none(),
                "search uses local runs and does not take --at"
            );
            run_search(&repository, &output, action)
        }
        Action::Init => {
            working_tree_only(&app.at)?;
            repository.init()?;
            let version = repository.format_version()?;
            output.write(&serde_json::json!({"format": version}), |out| {
                writeln!(out, "Initialized .sci-git (format {version})")?;
                Ok(())
            })
        }
        Action::Migrate => {
            working_tree_only(&app.at)?;
            repository.migrate()?;
            let version = repository.format_version()?;
            output.write(&serde_json::json!({"format": version}), |out| {
                writeln!(
                    out,
                    ".sci-git format {version}. Run sci-git check to review existing records."
                )?;
                Ok(())
            })
        }
        Action::Add {
            kind,
            id,
            statement,
            fields,
        } => {
            working_tree_only(&app.at)?;
            let status = fields.status.unwrap_or(Status::Proposed);
            let mut node = Node {
                id,
                kind,
                statement,
                status,
                origin: fields
                    .origin
                    .or((kind == NodeKind::Claim).then_some(Origin::Conjecture)),
                disposition: None,
                scope: fields.scope,
                judgment_class: fields.class,
                author: fields.author,
                decision_reason: None,
                revision_reason: None,
                sources: fields.sources.into_sources(),
            };
            if status == Status::Proposed {
                node.revision_reason = fields.reason;
            } else {
                node.decision_reason = fields.reason;
            }
            repository.add_node(&node)?;
            output.write(&node, |out| text::node(out, &node))
        }
        Action::Edit {
            id,
            statement,
            clear_class,
            replace_sources,
            fields,
        } => {
            working_tree_only(&app.at)?;
            let node = repository.update_node(&id, fields.reason, |node| {
                if let Some(statement) = statement {
                    node.statement = statement;
                }
                if let Some(scope) = fields.scope {
                    node.scope = some_text(scope);
                }
                if let Some(author) = fields.author {
                    node.author = some_text(author);
                }
                if let Some(status) = fields.status {
                    node.status = status;
                }
                if let Some(origin) = fields.origin {
                    node.origin = Some(origin);
                }
                if clear_class {
                    node.judgment_class = None;
                } else if let Some(class) = fields.class {
                    node.judgment_class = Some(class);
                }
                if replace_sources {
                    node.sources.clear();
                }
                for source in fields.sources.into_sources() {
                    if !node.sources.contains(&source) {
                        node.sources.push(source);
                    }
                }
            })?;
            output.write(&node, |out| text::node(out, &node))
        }
        Action::Link {
            id,
            from,
            kind,
            to,
            reason,
            sources,
        } => {
            working_tree_only(&app.at)?;
            let link = Link {
                id,
                from,
                to,
                kind,
                reason,
                sources: sources.into_sources(),
            };
            repository.add_link(&link)?;
            output.write(&link, |out| text::relation(out, &link))
        }
        Action::Disposition(args) => {
            working_tree_only(&app.at)?;
            let DispositionArgs {
                kind,
                target,
                id,
                statement,
                reason,
                mut scope,
                previous,
                trigger,
                residual,
                reopen_when,
                loc,
                sources,
            } = args;
            if kind == DispositionKind::Reopened
                && scope.is_none()
                && let Some(previous) = &previous
            {
                scope = repository
                    .load()?
                    .node(previous)
                    .and_then(|node| node.scope.clone());
            }
            let mut sources = sources.into_sources();
            if let Some(loc) = loc {
                ensure!(
                    sources.len() == 1,
                    "--loc requires one source; use --source-json for multiple located sources"
                );
                sources = sources
                    .into_iter()
                    .map(|source| source.with_locator(Some(loc.clone())))
                    .collect();
            }
            let node = Node {
                id,
                kind: NodeKind::Judgment,
                statement,
                status: Status::Accepted,
                origin: None,
                disposition: Some(Disposition {
                    kind,
                    target,
                    previous,
                    trigger,
                    residual,
                    reopen_when,
                }),
                scope,
                judgment_class: None,
                author: None,
                decision_reason: Some(reason),
                revision_reason: None,
                sources,
            };
            repository.add_node(&node)?;
            output.id(&node, &node.id)
        }
        Action::Diff { from, to } => {
            ensure!(app.at.is_none(), "diff takes two refs as arguments");
            let (from, before) = repository.load_at(&from)?;
            let (to, after) = repository.load_at(&to)?;
            let diff = before.diff(&after, &from, &to);
            output.write(&diff, |out| text::diff(out, &diff))
        }
        action => {
            ensure!(
                !matches!(&action, Action::Tui) || !app.json,
                "tui requires an interactive terminal"
            );
            let (snapshot, mut graph) = if let Some(reference) = app.at.as_deref() {
                let (commit, graph) = repository.load_at(reference)?;
                (Some(commit), graph)
            } else {
                (None, repository.load()?)
            };
            let approved = if let Some(signers) = app.allowed_signers.as_deref() {
                repository.verify_approval(
                    snapshot.as_deref().context("approval requires a Git ref")?,
                    signers,
                )?;
                true
            } else {
                false
            };
            if !approved && !matches!(action, Action::Check { .. }) {
                if snapshot.is_none() {
                    repository.apply_local_confirmations(&mut graph)?;
                } else {
                    graph.leave_constraints_proposed();
                }
            }
            let name = snapshot.as_deref().unwrap_or("working tree");
            match action {
                Action::Show { id } => {
                    let node = graph
                        .node(&id)
                        .with_context(|| format!("unknown node {id:?}"))?;
                    output.write(node, |out| text::node(out, node))
                }
                Action::Find { query, status } => {
                    let nodes = graph.find(&query, status);
                    output.write(&nodes, |out| {
                        for node in &nodes {
                            writeln!(out, "{}", text::summary(node))?;
                        }
                        Ok(())
                    })
                }
                Action::Trace { id, budget } => {
                    let trace = graph.trace(name, &id, budget.depth, budget.limit)?;
                    output.write(&trace, |out| text::trace(out, &trace))
                }
                Action::Context {
                    query,
                    status,
                    explore,
                    budget,
                } => {
                    let mode = if explore {
                        ContextMode::Exploratory
                    } else {
                        ContextMode::Focused
                    };
                    let trace =
                        graph.context(name, &query, status, budget.depth, budget.limit, mode)?;
                    output.write(&trace, |out| text::trace(out, &trace))
                }
                Action::Check { base } => {
                    let mut notes = repository.review(&graph, snapshot.as_deref(), approved);
                    if let Some(base) = base {
                        let (_, prior) = repository.load_at(&base)?;
                        repository.review_changes(
                            &prior,
                            &graph,
                            approved || snapshot.is_none(),
                            &mut notes,
                        );
                    }
                    output.write(&notes, |out| {
                        writeln!(
                            out,
                            "Structure valid: {} nodes, {} relations",
                            graph.nodes().count(),
                            graph.links().count()
                        )?;
                        for note in &notes {
                            let level = if note.blocking { "error" } else { "review" };
                            if let Some(source) = &note.source {
                                writeln!(
                                    out,
                                    "  {level} {} ({source}): {}",
                                    note.record, note.message
                                )?;
                            } else {
                                writeln!(out, "  {level} {}: {}", note.record, note.message)?;
                            }
                        }
                        Ok(())
                    })?;
                    ensure!(
                        !notes.iter().any(|note| note.blocking),
                        "research records failed admission checks"
                    );
                    Ok(())
                }
                Action::Tui => tui::run(graph, name, snapshot.is_none().then_some(&repository)),
                _ => unreachable!("writes and diff are handled before loading a snapshot"),
            }
        }
    }
}

fn run_search(repository: &Repository, output: &Output, action: SearchAction) -> Result<()> {
    match action {
        SearchAction::Show { id } => write_search(output, &Run::load(repository, &id)?),
        SearchAction::Import { directory, node } => {
            check_search_node(repository, node.as_deref())?;
            let run = Run::import(quick::new_id("search")?, node, &directory)?;
            run.store(repository)?;
            output.id(&run, &run.id)
        }
        SearchAction::Run {
            source,
            query,
            node,
            limit,
            abstracts,
            runtime_config,
        } => {
            check_search_node(repository, node.as_deref())?;
            ensure!(!query.trim().is_empty(), "search query is empty");
            ensure!(
                abstracts <= limit,
                "--abstracts must be no greater than --limit"
            );
            ensure!(
                abstracts == 0 || source.contains(&Provider::Cnki),
                "--abstracts requires the CNKI source"
            );
            let request = SearchRequest {
                id: quick::new_id("search")?,
                source,
                query,
                limit,
                abstracts,
                runtime_config,
            };
            let results = run_providers(&request)?;
            let run = Run::new(request.id, node, results);
            run.store(repository)?;
            write_search(output, &run)?;
            ensure!(
                run.results.status != search::Status::Failed,
                "search {} failed",
                run.id
            );
            Ok(())
        }
    }
}

fn check_search_node(repository: &Repository, node: Option<&str>) -> Result<()> {
    let graph = repository.load()?;
    if let Some(id) = node {
        ensure!(graph.node(id).is_some(), "unknown node {id:?}");
    }
    Ok(())
}

fn run_providers(request: &SearchRequest) -> Result<search::Results> {
    let python = env::var_os("SCI_GIT_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let mut child = Command::new(python)
        .args(["-X", "utf8", "-m", "sci_git_search"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context(
            "start search providers (install python -m pip install ./search or set SCI_GIT_PYTHON)",
        )?;
    let input = child.stdin.take().context("open search provider input")?;
    let written = serde_json::to_writer(input, request);
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "search provider process failed ({})",
        output.status
    );
    written?;
    serde_json::from_slice(&output.stdout).context("parse search provider results")
}

fn write_search(output: &Output, run: &Run) -> Result<()> {
    output.write(run, |out| {
        let results = &run.results;
        writeln!(
            out,
            "{} {} ({} records)",
            run.id,
            results.status,
            results.records.len()
        )?;
        for query in &results.queries {
            writeln!(out, "  {}: {}", query.source, query.query)?;
        }
        for paper in &results.records {
            writeln!(out, "  {}  {}", paper.record_id, paper.title)?;
        }
        for error in &results.errors {
            writeln!(out, "  {}: {}", error.source, error.message)?;
        }
        Ok(())
    })
}

fn working_tree_only(at: &Option<String>) -> Result<()> {
    if at.is_some() {
        bail!("this command writes to the working tree and does not take --at");
    }
    Ok(())
}

fn some_text(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

struct Output {
    json: bool,
}

impl Output {
    fn id(&self, value: &impl Serialize, id: &str) -> Result<()> {
        self.write(value, |out| {
            writeln!(out, "{id}")?;
            Ok(())
        })
    }

    fn write(
        &self,
        value: &impl Serialize,
        text: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let mut out = io::stdout().lock();
        if self.json {
            serde_json::to_writer_pretty(&mut out, value)?;
            writeln!(out)?;
        } else {
            text(&mut out)?;
        }
        Ok(())
    }
}
