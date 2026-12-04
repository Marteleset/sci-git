use crate::model::{Link, LinkKind, Node, Status};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Default)]
pub struct Graph {
    nodes: BTreeMap<String, Node>,
    links: BTreeMap<String, Link>,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMode {
    #[default]
    Focused,
    Exploratory,
}

#[derive(Debug, Serialize)]
pub struct Trace<'a> {
    pub snapshot: &'a str,
    pub mode: ContextMode,
    pub nodes: Vec<TraceNode<'a>>,
    pub relations: Vec<&'a Link>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispositions: Vec<&'a Node>,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct TraceNode<'a> {
    pub node: &'a Node,
    pub depth: Option<usize>,
    pub exploration: bool,
}

impl Graph {
    pub(crate) fn from_records(nodes: Vec<Node>, links: Vec<Link>) -> Result<Self> {
        let mut graph = Self::default();
        for node in nodes {
            node.validate()
                .with_context(|| format!("node {}", node.id))?;
            graph.ensure_unused(&node.id)?;
            graph.nodes.insert(node.id.clone(), node);
        }
        for link in links {
            graph
                .validate_new_link(&link)
                .with_context(|| format!("relation {}", link.id))?;
            graph.links.insert(link.id.clone(), link);
        }
        Ok(graph)
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn links(&self) -> impl Iterator<Item = &Link> {
        self.links.values()
    }

    pub(crate) fn dispositions_for<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Node> {
        self.nodes().filter(move |node| {
            node.status == Status::Accepted
                && node
                    .disposition
                    .as_ref()
                    .is_some_and(|judgment| judgment.target == id)
        })
    }

    pub fn leave_constraints_proposed(&mut self) {
        self.keep_confirmed_constraints(|_| false);
    }

    pub(crate) fn keep_confirmed_constraints(&mut self, confirmed: impl Fn(&Node) -> bool) {
        for node in self.nodes.values_mut().filter(|node| node.binding()) {
            if !confirmed(node) {
                node.status = Status::Proposed;
            }
        }
    }

    pub fn relations<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Link> {
        self.links()
            .filter(move |link| link.from == id || link.to == id)
    }

    pub fn find(&self, query: &str, status: Option<Status>) -> Vec<&Node> {
        let query = query.to_lowercase();
        self.nodes()
            .filter(|node| status.is_none_or(|status| node.status == status))
            .filter(|node| {
                node.id.contains(&query)
                    || node.statement.to_lowercase().contains(&query)
                    || node
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.to_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn trace<'a>(
        &'a self,
        snapshot: &'a str,
        id: &str,
        depth: usize,
        limit: usize,
    ) -> Result<Trace<'a>> {
        let root = self
            .node(id)
            .with_context(|| format!("unknown node {id:?}"))?;
        self.walk(snapshot, vec![root], depth, limit, ContextMode::Focused)
    }

    pub fn context<'a>(
        &'a self,
        snapshot: &'a str,
        query: &str,
        status: Option<Status>,
        depth: usize,
        limit: usize,
        mode: ContextMode,
    ) -> Result<Trace<'a>> {
        let roots = if let Some(node) = self
            .node(query)
            .filter(|node| status.is_none_or(|status| node.status == status))
        {
            vec![node]
        } else if query.is_empty() && matches!(mode, ContextMode::Exploratory) {
            Vec::new()
        } else {
            self.find(query, status)
        };
        ensure!(
            !roots.is_empty() || query.is_empty(),
            "no nodes match {query:?}"
        );
        self.walk(snapshot, roots, depth, limit, mode)
    }

    fn walk<'a>(
        &'a self,
        snapshot: &'a str,
        roots: Vec<&'a Node>,
        max_depth: usize,
        limit: usize,
        mode: ContextMode,
    ) -> Result<Trace<'a>> {
        ensure!(limit > 0, "limit must be at least 1");
        let mut adjacency: BTreeMap<&str, Vec<&Link>> = BTreeMap::new();
        for link in self.links() {
            adjacency.entry(&link.from).or_default().push(link);
            if link.from != link.to {
                adjacency.entry(&link.to).or_default().push(link);
            }
        }
        // Show counterevidence first when the budget cannot fit every relation.
        for links in adjacency.values_mut() {
            links.sort_by_key(|link| relation_priority(link));
        }
        let mut related: Vec<&Link> = self.links().collect();
        related.sort_by_key(|link| relation_priority(link));

        let root_ids: BTreeSet<&str> = roots.iter().map(|node| node.id.as_str()).collect();
        let mut exploration = Vec::new();
        if matches!(mode, ContextMode::Exploratory) {
            exploration.extend(self.nodes().filter(|node| {
                !root_ids.contains(node.id.as_str())
                    && (node.status == Status::Proposed
                        || adjacency.get(node.id.as_str()).is_some_and(|links| {
                            links.iter().any(|link| link.kind == LinkKind::Challenges)
                        }))
            }));
            exploration.sort_by_key(|node| {
                let priority = match adjacency.get(node.id.as_str()) {
                    None => 0,
                    Some(links) if links.iter().any(|link| link.kind == LinkKind::Challenges) => 1,
                    Some(_) => 2,
                };
                (priority, node.id.as_str())
            });
        }
        let reserve = if roots.is_empty() {
            limit
        } else {
            (limit / 3).max(1).min(limit - 1)
        };
        let focused_limit = limit - reserve.min(exploration.len());
        let mut pending = VecDeque::new();
        let mut depths = BTreeMap::new();
        for node in roots.iter().take(focused_limit) {
            pending.push_back((node.id.as_str(), 0));
            depths.insert(node.id.as_str(), 0);
        }
        let mut entries = Vec::new();
        let mut omitted = BTreeSet::new();
        while let Some((id, depth)) = pending.pop_front() {
            entries.push(TraceNode {
                node: &self.nodes[id],
                depth: Some(depth),
                exploration: false,
            });
            for link in adjacency.get(id).into_iter().flatten() {
                let other = if link.from == id {
                    link.to.as_str()
                } else {
                    link.from.as_str()
                };
                if depths.contains_key(other) {
                    continue;
                }
                if depth == max_depth || depths.len() == focused_limit {
                    omitted.insert(other);
                    continue;
                }
                pending.push_back((other, depth + 1));
                depths.insert(other, depth + 1);
            }
        }
        let mut included: BTreeSet<&str> = depths.keys().copied().collect();
        let mut truncated = roots.len() > focused_limit;
        for node in exploration {
            if included.contains(node.id.as_str()) {
                continue;
            }
            if entries.len() == limit {
                truncated = true;
                break;
            }
            included.insert(&node.id);
            entries.push(TraceNode {
                node,
                depth: None,
                exploration: true,
            });
        }
        truncated |= omitted.iter().any(|id| !included.contains(id));
        let mut relations: Vec<_> = related
            .into_iter()
            .filter(|link| {
                included.contains(link.from.as_str()) && included.contains(link.to.as_str())
            })
            .take(limit.saturating_mul(3).saturating_add(1))
            .collect();
        if relations.len() > limit.saturating_mul(3) {
            relations.pop();
            truncated = true;
        }
        let mut dispositions = Vec::new();
        let valid: Vec<_> = self
            .nodes()
            .filter(|node| {
                node.status == Status::Accepted
                    && node.disposition.is_some()
                    && crate::admission::node(node, self).is_ok()
            })
            .collect();
        let replaced: BTreeSet<_> = valid
            .iter()
            .filter_map(|node| node.disposition.as_ref()?.previous.as_deref())
            .collect();
        for entry in &entries {
            for &judgment in valid.iter().filter(|node| {
                node.disposition
                    .as_ref()
                    .is_some_and(|d| d.target == entry.node.id)
                    && !replaced.contains(node.id.as_str())
            }) {
                if dispositions.len() == limit {
                    truncated = true;
                    break;
                }
                dispositions.push(judgment);
            }
        }
        Ok(Trace {
            snapshot,
            mode,
            nodes: entries,
            relations,
            dispositions,
            truncated,
        })
    }

    pub(crate) fn ensure_unused(&self, id: &str) -> Result<()> {
        ensure!(
            !self.nodes.contains_key(id) && !self.links.contains_key(id),
            "ID {id:?} already exists"
        );
        Ok(())
    }

    pub(crate) fn validate_new_link(&self, link: &Link) -> Result<()> {
        link.validate()?;
        self.ensure_unused(&link.id)?;
        for id in [&link.from, &link.to] {
            ensure!(self.nodes.contains_key(id), "unknown endpoint {id:?}");
        }
        Ok(())
    }

    pub fn diff<'a>(&'a self, other: &'a Self, from: &'a str, to: &'a str) -> SemanticDiff<'a> {
        SemanticDiff {
            from,
            to,
            nodes: changes(&self.nodes, &other.nodes),
            relations: changes(&self.links, &other.links),
        }
    }
}

fn relation_priority(link: &Link) -> u8 {
    match link.kind {
        LinkKind::Challenges => 0,
        LinkKind::DependsOn => 1,
        LinkKind::Supports => 2,
        LinkKind::Informs => 3,
        LinkKind::Supersedes => 4,
    }
}

#[derive(Debug, Serialize)]
pub struct SemanticDiff<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub nodes: Vec<Change<'a, Node>>,
    pub relations: Vec<Change<'a, Link>>,
}

#[derive(Debug, Serialize)]
pub struct Change<'a, T> {
    pub id: &'a str,
    pub before: Option<&'a T>,
    pub after: Option<&'a T>,
}

fn changes<'a, T: PartialEq>(
    before: &'a BTreeMap<String, T>,
    after: &'a BTreeMap<String, T>,
) -> Vec<Change<'a, T>> {
    let ids: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    ids.into_iter()
        .filter_map(|id| {
            let before = before.get(id);
            let after = after.get(id);
            (before != after).then_some(Change { id, before, after })
        })
        .collect()
}
