use anyhow::{Result, ensure};
use ratatui::{
    Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};
use sci_git::{Graph, JudgmentClass, Link, LinkKind, Node, NodeKind, Repository, Status};
use std::io::{self, IsTerminal};

const BACKGROUND: Color = Color::Rgb(17, 23, 31);
const PANEL: Color = Color::Rgb(22, 31, 41);
const INK: Color = Color::Rgb(229, 236, 242);
const MUTED: Color = Color::Rgb(155, 173, 190);
const BORDER: Color = Color::Rgb(71, 96, 116);
const ACCENT: Color = Color::Rgb(111, 215, 202);
const AMBER: Color = Color::Rgb(255, 205, 129);
const CORAL: Color = Color::Rgb(250, 155, 148);

pub fn run(graph: Graph, snapshot: &str, repository: Option<&Repository>) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "tui requires an interactive terminal"
    );
    let mut view = View::new(graph, snapshot, repository);
    ratatui::run(|terminal| -> io::Result<()> {
        loop {
            terminal.draw(|frame| view.draw(frame))?;
            if let Event::Key(key) = event::read()?
                && matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
                && view.handle_key(key)
            {
                return Ok(());
            }
        }
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum Filter {
    All,
    Proposed,
    Challenges,
}

impl Filter {
    fn title(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Proposed => "Proposed",
            Self::Challenges => "Challenges",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::All => Self::Proposed,
            Self::Proposed => Self::Challenges,
            Self::Challenges => Self::All,
        }
    }
}

enum Mode {
    Browse,
    Search,
    Note(String),
    Constraint(ConstraintForm),
    Relations,
    Help,
}

enum ConstraintAction {
    New,
    Revise(Box<Node>),
    Confirm(Box<Node>),
}

struct ConstraintForm {
    action: ConstraintAction,
    fields: [String; 3],
    active: usize,
}

impl ConstraintForm {
    fn new(action: ConstraintAction) -> Self {
        let (statement, scope) = match &action {
            ConstraintAction::New => (String::new(), String::new()),
            ConstraintAction::Revise(node) | ConstraintAction::Confirm(node) => (
                node.statement.clone(),
                node.scope.clone().unwrap_or_default(),
            ),
        };
        let active = if matches!(action, ConstraintAction::Confirm(_)) {
            2
        } else {
            0
        };
        Self {
            action,
            fields: [statement, scope, String::new()],
            active,
        }
    }

    fn handle_input(&mut self, key: KeyEvent) {
        let confirming = matches!(self.action, ConstraintAction::Confirm(_));
        match key.code {
            KeyCode::Tab if !confirming => self.active = (self.active + 1) % self.fields.len(),
            KeyCode::BackTab if !confirming => {
                self.active = (self.active + self.fields.len() - 1) % self.fields.len()
            }
            KeyCode::Backspace => {
                self.fields[self.active].pop();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.fields[self.active].clear()
            }
            KeyCode::Char(ch) if text_key(key) => self.fields[self.active].push(ch),
            _ => {}
        }
    }

    fn draw(&self, frame: &mut Frame<'_>, area: Rect) {
        let title = match self.action {
            ConstraintAction::New => " New constraint ",
            ConstraintAction::Revise(_) => " Revise constraint ",
            ConstraintAction::Confirm(_) => " Confirm constraint in this worktree ",
        };
        let mut lines = Vec::new();
        for (index, label) in ["Statement", "Scope", "Reason"].into_iter().enumerate() {
            let selected = index == self.active;
            lines.push(Line::styled(label, if selected { ACCENT } else { MUTED }));
            let cursor = if selected { "▏" } else { "" };
            let value = &self.fields[index];
            let value = if value.is_empty() && !selected {
                "—"
            } else {
                value
            };
            lines.push(Line::raw(format!("{value}{cursor}")));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(panel(title, BORDER))
                .wrap(Wrap { trim: false }),
            area,
        );
    }
}

struct View<'a> {
    graph: Graph,
    snapshot: &'a str,
    repository: Option<&'a Repository>,
    records: Vec<String>,
    selection: ListState,
    relation_selection: ListState,
    filter: Filter,
    query: String,
    mode: Mode,
    previous: Vec<(String, Filter, String)>,
    notice: String,
    detail_scroll: u16,
    detail_page: u16,
    needs_migration: bool,
}

impl<'a> View<'a> {
    fn new(graph: Graph, snapshot: &'a str, repository: Option<&'a Repository>) -> Self {
        let mut view = Self {
            graph,
            snapshot,
            repository,
            records: Vec::new(),
            selection: ListState::default(),
            relation_selection: ListState::default(),
            filter: Filter::All,
            query: String::new(),
            mode: Mode::Browse,
            previous: Vec::new(),
            notice: String::new(),
            detail_scroll: 0,
            detail_page: 1,
            needs_migration: repository.is_some_and(|repo| repo.format_version().ok() == Some(1)),
        };
        view.refresh();
        view
    }

    fn refresh(&mut self) {
        self.records = self
            .graph
            .find(&self.query, None)
            .into_iter()
            .filter(|node| match self.filter {
                Filter::All => true,
                Filter::Proposed => node.status == Status::Proposed,
                Filter::Challenges => self
                    .graph
                    .relations(&node.id)
                    .any(|link| link.kind == LinkKind::Challenges),
            })
            .map(|node| node.id.clone())
            .collect();
        self.selection
            .select((!self.records.is_empty()).then_some(0));
        *self.selection.offset_mut() = 0;
        self.detail_scroll = 0;
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        self.notice.clear();
        if let Mode::Constraint(form) = &mut self.mode {
            match key.code {
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    if let Err(error) = self.save_constraint() {
                        self.notice = format!("{error:#}");
                    }
                }
                KeyCode::Esc => self.mode = Mode::Browse,
                _ => form.handle_input(key),
            }
            return false;
        }
        if let Mode::Note(statement) = &mut self.mode {
            match key.code {
                KeyCode::Enter => {
                    if let Err(error) = self.save_note() {
                        self.notice = format!("{error:#}");
                    }
                }
                KeyCode::Esc => self.mode = Mode::Browse,
                KeyCode::Backspace => {
                    statement.pop();
                }
                KeyCode::Char(ch) if text_key(key) => statement.push(ch),
                _ => {}
            }
            return false;
        }
        if matches!(self.mode, Mode::Search) {
            match key.code {
                KeyCode::Enter | KeyCode::Esc => self.mode = Mode::Browse,
                KeyCode::Backspace => {
                    self.query.pop();
                    self.refresh();
                }
                KeyCode::Char(ch) if text_key(key) => {
                    self.query.push(ch);
                    self.refresh();
                }
                _ => {}
            }
            return false;
        }
        if key.code == KeyCode::Char('q') {
            return true;
        }
        if matches!(self.mode, Mode::Help) {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Backspace
            ) {
                self.mode = Mode::Browse;
            }
            return false;
        }
        if matches!(self.mode, Mode::Relations) {
            match key.code {
                KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('l') => self.mode = Mode::Browse,
                KeyCode::Up | KeyCode::Char('k') => self.move_relation(-1),
                KeyCode::Down | KeyCode::Char('j') => self.move_relation(1),
                KeyCode::Enter => self.follow_relation(),
                _ => {}
            }
            return false;
        }
        match key.code {
            KeyCode::Char('/') => self.mode = Mode::Search,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('n') if self.repository.is_some() => {
                self.mode = Mode::Note(String::new())
            }
            KeyCode::Char('n') => self.notice = "Historical snapshot is read-only".into(),
            KeyCode::Char('c' | 'e' | 'a') => self.open_constraint(key.code),
            KeyCode::Char('m') if self.needs_migration => {
                if let Some(repo) = self.repository {
                    match repo.migrate() {
                        Ok(()) => {
                            self.needs_migration = false;
                            self.notice = "Upgraded to format 2".into();
                        }
                        Err(error) => self.notice = format!("{error:#}"),
                    }
                }
            }
            KeyCode::Char('l') if self.current().is_some() => {
                self.relation_selection = ListState::default();
                self.relation_selection
                    .select((!self.related().is_empty()).then_some(0));
                self.mode = Mode::Relations;
            }
            KeyCode::Backspace => {
                if let Some((id, filter, query)) = self.previous.pop() {
                    self.filter = filter;
                    self.query = query;
                    self.refresh();
                    self.select_id(&id);
                }
            }
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.refresh();
            }
            KeyCode::Tab => {
                self.filter = self.filter.next();
                self.refresh();
            }
            KeyCode::Up | KeyCode::Char('k') => self.select(-1),
            KeyCode::Down | KeyCode::Char('j') => self.select(1),
            KeyCode::PageUp => {
                self.detail_scroll = self.detail_scroll.saturating_sub(self.detail_page)
            }
            KeyCode::PageDown => {
                self.detail_scroll = self.detail_scroll.saturating_add(self.detail_page)
            }
            _ => {}
        }
        false
    }

    fn current(&self) -> Option<&Node> {
        self.selection
            .selected()
            .and_then(|index| self.graph.node(&self.records[index]))
    }

    fn select_id(&mut self, id: &str) {
        if let Some(index) = self.records.iter().position(|record| record == id) {
            self.selection.select(Some(index));
        }
    }

    fn save_note(&mut self) -> Result<()> {
        let Mode::Note(statement) = &self.mode else {
            return Ok(());
        };
        ensure!(!statement.trim().is_empty(), "Enter a note before saving");
        let repository = self.repository.expect("working tree note editor");
        let node = crate::quick::note(repository, NodeKind::Claim, statement.trim().to_owned())?;
        self.refresh_after_save(&node.id, Filter::Proposed)?;
        self.notice = format!("Saved {}", node.id);
        Ok(())
    }

    fn open_constraint(&mut self, key: KeyCode) {
        if self.repository.is_none() {
            self.notice = "Historical snapshot is read-only".into();
            return;
        }
        if self.needs_migration {
            self.notice = "Press m to upgrade to format 2".into();
            return;
        }
        if key == KeyCode::Char('c') {
            self.mode = Mode::Constraint(ConstraintForm::new(ConstraintAction::New));
            return;
        }
        let Some(node) = self
            .current()
            .filter(|node| node.judgment_class == Some(JudgmentClass::Constraint))
        else {
            self.notice = "Select a hard constraint".into();
            return;
        };
        let action = if key == KeyCode::Char('e') {
            ConstraintAction::Revise(Box::new(node.clone()))
        } else if node.status == Status::Proposed {
            ConstraintAction::Confirm(Box::new(node.clone()))
        } else {
            self.notice = "Select a proposed hard constraint to confirm".into();
            return;
        };
        self.mode = Mode::Constraint(ConstraintForm::new(action));
    }

    fn save_constraint(&mut self) -> Result<()> {
        let Mode::Constraint(form) = &self.mode else {
            return Ok(());
        };
        let repo = self
            .repository
            .ok_or_else(|| anyhow::anyhow!("historical snapshot is read-only"))?;
        let statement = form.fields[0].trim().to_owned();
        let scope = form.fields[1].trim();
        let scope = (!scope.is_empty()).then(|| scope.to_owned());
        let reason = form.fields[2].trim().to_owned();
        let node = match &form.action {
            ConstraintAction::New => {
                let node = Node {
                    id: crate::quick::new_id("constraint")?,
                    kind: NodeKind::Judgment,
                    statement,
                    status: Status::Proposed,
                    origin: None,
                    disposition: None,
                    scope,
                    judgment_class: Some(JudgmentClass::Constraint),
                    author: None,
                    decision_reason: None,
                    revision_reason: (!reason.is_empty()).then_some(reason),
                    sources: Vec::new(),
                };
                repo.add_node(&node)?;
                node
            }
            ConstraintAction::Revise(expected) => {
                repo.revise_local_constraint(expected, statement, scope, reason)?
            }
            ConstraintAction::Confirm(expected) => {
                repo.confirm_local_constraint(expected, reason)?
            }
        };
        let confirmed = node.status == Status::Accepted;
        self.refresh_after_save(
            &node.id,
            if confirmed {
                Filter::All
            } else {
                Filter::Proposed
            },
        )?;
        self.notice = if confirmed {
            format!("Confirmed {} in this worktree", node.id)
        } else {
            format!("Saved {} as a proposal", node.id)
        };
        Ok(())
    }

    fn refresh_after_save(&mut self, id: &str, filter: Filter) -> Result<()> {
        let repository = self.repository.expect("working tree editor");
        self.graph = repository.load()?;
        repository.apply_local_confirmations(&mut self.graph)?;
        self.mode = Mode::Browse;
        self.query.clear();
        self.filter = filter;
        self.refresh();
        self.select_id(id);
        Ok(())
    }

    fn related(&self) -> Vec<&Link> {
        let mut links: Vec<_> = self
            .current()
            .into_iter()
            .flat_map(|node| self.graph.relations(&node.id))
            .collect();
        links.sort_by_key(|link| link.kind != LinkKind::Challenges);
        links
    }

    fn move_relation(&mut self, delta: isize) {
        if let Some(index) = self.relation_selection.selected() {
            self.relation_selection.select(Some(
                index
                    .saturating_add_signed(delta)
                    .min(self.related().len() - 1),
            ));
        }
    }

    fn follow_relation(&mut self) {
        let Some(index) = self.relation_selection.selected() else {
            return;
        };
        let Some(node) = self.current() else {
            return;
        };
        let links = self.related();
        let link = links[index];
        let target = if node.id == link.from {
            link.to.clone()
        } else {
            link.from.clone()
        };
        self.previous
            .push((node.id.clone(), self.filter, self.query.clone()));
        self.mode = Mode::Browse;
        self.filter = Filter::All;
        self.query.clear();
        self.refresh();
        self.select_id(&target);
    }

    fn select(&mut self, delta: isize) {
        if let Some(selected) = self.selection.selected() {
            self.selection.select(Some(
                selected
                    .saturating_add_signed(delta)
                    .min(self.records.len() - 1),
            ));
            self.detail_scroll = 0;
        }
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        frame.render_widget(
            Block::new().style(Style::new().fg(INK).bg(BACKGROUND)),
            area,
        );
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(2),
        ])
        .areas(area);
        let [list, detail] = if body.width >= 76 {
            Layout::horizontal([Constraint::Percentage(37), Constraint::Fill(1)]).areas(body)
        } else {
            Layout::vertical([Constraint::Percentage(39), Constraint::Fill(1)]).areas(body)
        };
        let snapshot = self.snapshot.get(..12).unwrap_or(self.snapshot);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " sci-git ",
                    Style::new()
                        .fg(BACKGROUND)
                        .bg(ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {snapshot}"), MUTED),
            ])),
            header,
        );

        let records = self
            .records
            .iter()
            .filter_map(|id| self.graph.node(id))
            .map(|node| {
                let statement = node.statement.lines().next().unwrap_or_default();
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(&node.id, INK),
                        Span::styled(format!("  {}", node.status), status_color(node.status)),
                    ]),
                    Line::from(Span::styled(statement, MUTED)),
                ])
            });
        let list_widget = List::new(records)
            .block(panel(
                format!(" {} · {} ", self.filter.title(), self.records.len()),
                BORDER,
            ))
            .highlight_symbol("▌ ")
            .highlight_style(
                Style::new()
                    .bg(Color::Rgb(35, 58, 70))
                    .add_modifier(Modifier::BOLD),
            );
        frame.render_stateful_widget(list_widget, list, &mut self.selection);
        match self.mode {
            Mode::Help => frame.render_widget(Paragraph::new("↑↓ / j k  Select\nPgUp/PgDn  Read details\n/  Search\nTab  Change filter\nn  Capture a proposed claim\nc  New hard constraint\ne  Revise selected constraint\na  Confirm selected constraint\nm  Upgrade a format-1 worktree\nl  List relations, Enter follows\nBackspace  Return after following a relation\nEsc / ?  Close help\nq  Quit")
                .block(panel(" Keys ", BORDER)).wrap(Wrap { trim: false }), detail),
            Mode::Relations => self.draw_relations(frame, detail),
            Mode::Constraint(ref form) => form.draw(frame, detail),
            _ => self.draw_detail(frame, detail),
        }

        let prompt = match &self.mode {
            Mode::Search => format!(" / {}▏\n Enter finish · Esc close", self.query),
            Mode::Note(statement) => format!(
                " Note: {statement}▏\n {}",
                if self.notice.is_empty() {
                    "Enter save · Esc cancel"
                } else {
                    &self.notice
                }
            ),
            Mode::Relations => " ↑↓ Select  Enter Follow  Esc Back".into(),
            Mode::Constraint(form) => {
                let keys = if matches!(form.action, ConstraintAction::Confirm(_)) {
                    " Enter confirm  Esc cancel"
                } else {
                    " Tab field  Ctrl+U clear  Enter save proposal  Esc cancel"
                };
                format!("{keys}\n {}", self.notice)
            }
            _ if !self.notice.is_empty() => format!(" {}", self.notice),
            _ if self.needs_migration => " m Upgrade to format 2  ? Keys  q Quit".into(),
            _ if !self.query.is_empty() => format!(
                " / {} · Esc clear   n Note  l Relations  ? Keys",
                self.query
            ),
            _ => " ↑↓ Select  / Search  n Note  c Constraint  e Revise  a Confirm  ? Keys".into(),
        };
        frame.render_widget(
            Paragraph::new(prompt).style(
                if matches!(
                    self.mode,
                    Mode::Search | Mode::Note(_) | Mode::Constraint(_)
                ) {
                    ACCENT
                } else {
                    MUTED
                },
            ),
            footer,
        );
    }

    fn draw_relations(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let Some(node) = self.current() else {
            return;
        };
        let rows: Vec<_> = self
            .related()
            .into_iter()
            .map(|link| {
                let (id, arrow) = if node.id == link.from {
                    (&link.to, "→")
                } else {
                    (&link.from, "←")
                };
                ListItem::new(vec![
                    Line::from(format!("{arrow} {} · {id}", link.kind)),
                    Line::from(link.reason.clone()),
                ])
            })
            .collect();
        if rows.is_empty() {
            frame.render_widget(
                Paragraph::new("No relations yet.").block(panel(" Relations ", BORDER)),
                area,
            );
        } else {
            let widget = List::new(rows)
                .block(panel(" Relations ", BORDER))
                .highlight_symbol("▌ ")
                .highlight_style(Style::new().fg(ACCENT));
            frame.render_stateful_widget(widget, area, &mut self.relation_selection);
        }
    }

    fn draw_detail(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let block = panel(" Detail ", BORDER);
        let content = block.inner(area);
        self.detail_page = content.height.saturating_sub(1).max(1);
        let lines = if let Some(node) = self.current() {
            self.detail_lines(node)
        } else if self.graph.nodes().next().is_none() {
            vec![Line::styled(
                "No records. Use sci-git add to capture a claim or judgment.",
                MUTED,
            )]
        } else {
            vec![Line::styled("No records match this filter.", MUTED)]
        };
        let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
        let bottom = paragraph
            .line_count(content.width)
            .saturating_sub(usize::from(content.height));
        self.detail_scroll = self
            .detail_scroll
            .min(u16::try_from(bottom).unwrap_or(u16::MAX));
        frame.render_widget(paragraph.block(block).scroll((self.detail_scroll, 0)), area);
    }

    fn detail_lines(&self, node: &Node) -> Vec<Line<'static>> {
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    node.id.clone(),
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {}", node.kind), MUTED),
                Span::styled(format!("  {}", node.status), status_color(node.status)),
            ]),
            Line::default(),
        ];
        append_lines(&mut lines, &node.statement, INK);
        for field in crate::text::node_fields(node) {
            append_lines(&mut lines, &field, MUTED);
        }
        if self.repository.is_some()
            && node.judgment_class == Some(JudgmentClass::Constraint)
            && node.status == Status::Accepted
        {
            lines.push(Line::styled("Confirmed in this worktree", ACCENT));
        }

        if !node.sources.is_empty() {
            section(&mut lines, "Sources", ACCENT);
            for source in &node.sources {
                append_lines(&mut lines, &format!("  {source}"), MUTED);
            }
        }

        let relations: Vec<_> = self.graph.relations(&node.id).collect();
        for challenges in [true, false] {
            let relevant: Vec<_> = relations
                .iter()
                .filter(|link| (link.kind == LinkKind::Challenges) == challenges)
                .collect();
            if relevant.is_empty() {
                continue;
            }
            let color = if challenges { CORAL } else { ACCENT };
            section(
                &mut lines,
                if challenges {
                    "Challenges"
                } else {
                    "Relations"
                },
                color,
            );
            for link in relevant {
                let (other, arrow) = if link.from == node.id {
                    (&link.to, "→")
                } else {
                    (&link.from, "←")
                };
                let other = self.graph.node(other).expect("validated relation endpoint");
                lines.push(Line::styled(
                    format!("  {arrow} {} · {} [{}]", link.kind, other.id, other.status),
                    color,
                ));
                append_lines(&mut lines, &other.statement, INK);
                if let Some(scope) = &other.scope {
                    append_lines(&mut lines, &format!("Scope: {scope}"), MUTED);
                }
                append_lines(&mut lines, &format!("Reason: {}", link.reason), MUTED);
                for source in &link.sources {
                    append_lines(&mut lines, &format!("  {source}"), MUTED);
                }
            }
        }
        lines
    }
}

fn text_key(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn append_lines(lines: &mut Vec<Line<'static>>, text: &str, color: Color) {
    lines.extend(
        text.split('\n')
            .map(|line| Line::styled(line.to_owned(), color)),
    );
}

fn section(lines: &mut Vec<Line<'static>>, title: &'static str, color: Color) {
    lines.push(Line::default());
    lines.push(Line::styled(
        title,
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    ));
}

fn panel(title: impl Into<Line<'static>>, border: Color) -> Block<'static> {
    Block::bordered()
        .title(title)
        .border_style(border)
        .style(Style::new().bg(PANEL).fg(INK))
}

fn status_color(status: Status) -> Color {
    match status {
        Status::Proposed => AMBER,
        Status::Accepted => ACCENT,
        Status::Rejected => CORAL,
        Status::Superseded => MUTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use sci_git::Repository;
    use std::{fs, process::Command};

    #[test]
    fn keyboard_creates_confirms_and_revises_a_hard_constraint() -> Result<()> {
        let folder = tempfile::tempdir()?;
        ensure!(
            Command::new("git")
                .current_dir(folder.path())
                .args(["init", "-q"])
                .status()?
                .success(),
            "init fixture"
        );
        let repository = Repository::discover(folder.path())?;
        repository.init()?;
        fs::write(
            folder.path().join(".sci-git/format.json"),
            r#"{"version":1}"#,
        )?;
        let mut view = View::new(repository.load()?, "working tree", Some(&repository));
        let press =
            |view: &mut View<'_>, code| view.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        let enter_text = |view: &mut View<'_>, text: &str| {
            for ch in text.chars() {
                press(view, KeyCode::Char(ch));
            }
        };
        assert!(view.needs_migration);
        press(&mut view, KeyCode::Char('m'));
        assert_eq!(repository.format_version()?, 2);
        press(&mut view, KeyCode::Char('c'));
        enter_text(&mut view, "控制周期为 50 μs");
        press(&mut view, KeyCode::Tab);
        enter_text(&mut view, "投运控制器");
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.current().unwrap().scope.as_deref(), Some("投运控制器"));
        assert_eq!(view.current().unwrap().status, Status::Proposed);
        press(&mut view, KeyCode::Char('a'));
        let mut terminal = Terminal::new(TestBackend::new(96, 24))?;
        terminal.draw(|frame| view.draw(frame))?;
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("Confirm constraint in this worktree"));
        press(&mut view, KeyCode::Esc);
        assert_eq!(view.current().unwrap().status, Status::Proposed);
        press(&mut view, KeyCode::Char('a'));
        press(&mut view, KeyCode::Enter);
        assert!(view.notice.contains("reason"));
        enter_text(&mut view, "按本轮控制周期整定");
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.current().unwrap().status, Status::Accepted);
        press(&mut view, KeyCode::Char('e'));
        view.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        enter_text(&mut view, "控制周期为 100 μs");
        press(&mut view, KeyCode::Tab);
        press(&mut view, KeyCode::Tab);
        enter_text(&mut view, "处理器时序变化");
        press(&mut view, KeyCode::Enter);
        let revised = view.current().unwrap();
        assert_eq!(revised.statement, "控制周期为 100 μs");
        assert_eq!(revised.status, Status::Proposed);
        assert_eq!(revised.decision_reason.as_deref(), Some("处理器时序变化"));
        Ok(())
    }

    #[test]
    fn keyboard_filters_and_search_change_the_rendered_records() -> Result<()> {
        let folder = tempfile::tempdir()?;
        ensure!(
            Command::new("git")
                .current_dir(folder.path())
                .args(["init", "-q"])
                .status()?
                .success(),
            "init fixture"
        );
        let repository = Repository::discover(folder.path())?;
        repository.init()?;
        for (id, status, statement) in [
            ("decay", "accepted", "Model predicts decay"),
            ("growth", "proposed", "PSCAD waveform grows"),
            ("pll", "proposed", "扫查锁相环带宽"),
        ] {
            fs::write(
                folder.path().join(format!(".sci-git/nodes/{id}.json")),
                serde_json::to_vec(
                    &serde_json::json!({"id": id, "kind": "claim", "status": status, "statement": statement}),
                )?,
            )?;
        }
        fs::write(folder.path().join(".sci-git/links/compare.json"),
            br#"{"id":"compare","kind":"challenges","from":"growth","to":"decay","reason":"Verify limiter action"}"#)?;
        let graph = repository.load()?;
        let mut terminal = Terminal::new(TestBackend::new(96, 24))?;
        let mut view = View::new(graph, "working tree", Some(&repository));
        let press =
            |view: &mut View<'_>, code| view.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        let render =
            |terminal: &mut Terminal<TestBackend>, view: &mut View<'_>| -> Result<String> {
                terminal.draw(|frame| view.draw(frame))?;
                Ok(terminal
                    .backend()
                    .buffer()
                    .content()
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect())
            };
        assert!(render(&mut terminal, &mut view)?.contains("Verify limiter action"));
        press(&mut view, KeyCode::Tab);
        press(&mut view, KeyCode::Down);
        assert_eq!(view.current().unwrap().id, "pll");
        press(&mut view, KeyCode::Tab);
        let challenges = render(&mut terminal, &mut view)?;
        assert!(challenges.contains("Challenges · 2"));
        assert!(!challenges.contains("  pll"));
        press(&mut view, KeyCode::Char('/'));
        for ch in "PSCAD".chars() {
            press(&mut view, KeyCode::Char(ch));
        }
        press(&mut view, KeyCode::Enter);
        let mut narrow = Terminal::new(TestBackend::new(52, 20))?;
        let results = render(&mut narrow, &mut view)?;
        assert!(results.contains("Challenges · 1"));
        assert!(results.contains("PSCAD waveform grows"));
        press(&mut view, KeyCode::Char('l'));
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.current().unwrap().id, "decay");
        press(&mut view, KeyCode::Backspace);
        assert_eq!(view.current().unwrap().id, "growth");
        press(&mut view, KeyCode::Char('n'));
        press(&mut view, KeyCode::Char('弃'));
        press(&mut view, KeyCode::Esc);
        assert_eq!(repository.load()?.nodes().count(), 3);
        press(&mut view, KeyCode::Char('n'));
        for ch in "观察限流前后的波形".chars() {
            press(&mut view, KeyCode::Char(ch));
        }
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.current().unwrap().statement, "观察限流前后的波形");
        assert_eq!(repository.load()?.nodes().count(), 4);
        assert!(press(&mut view, KeyCode::Char('q')));
        Ok(())
    }
}
