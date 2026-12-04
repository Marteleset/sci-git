use crate::{DispositionKind, Graph, Link, LinkKind, Node, NodeKind, Origin, SourceRef, Status};
use anyhow::{Context, Result, ensure};

pub(crate) fn transition(
    previous: Option<&Node>,
    next: Option<&Node>,
    approved: bool,
) -> Result<()> {
    if previous == next {
        return Ok(());
    }
    if let Some(next) = next {
        ensure!(
            approved || !next.binding(),
            "binding constraint changes require independent approval"
        );
    }
    if let Some(previous) = previous {
        mutable(previous, approved)?;
        if let Some(next) = next {
            ensure!(
                previous.kind == next.kind,
                "a revision keeps the same node kind"
            );
            if previous.status != next.status {
                required("decision reason", next.decision_reason.as_deref())?;
            } else if previous.status == Status::Accepted
                && (previous.statement != next.statement
                    || previous.scope != next.scope
                    || previous.origin != next.origin)
            {
                required("revision reason", next.revision_reason.as_deref())?;
            }
        } else {
            ensure!(
                previous.status != Status::Accepted,
                "use an explicit decision to withdraw an accepted node"
            );
        }
    }
    Ok(())
}

pub(crate) fn mutable(previous: &Node, approved: bool) -> Result<()> {
    ensure!(
        approved || !previous.binding(),
        "binding constraint changes require independent approval"
    );
    ensure!(
        previous.disposition.is_none() || previous.status != Status::Accepted,
        "record a new judgment to replace an accepted disposition"
    );
    Ok(())
}

pub(crate) fn node(node: &Node, graph: &Graph) -> Result<()> {
    text("statement", &node.statement, 256)?;
    for (field, value, limit) in [
        ("scope", &node.scope, 256),
        ("decision reason", &node.decision_reason, 256),
        ("revision reason", &node.revision_reason, 256),
        ("author", &node.author, 80),
    ] {
        if let Some(value) = value {
            text(field, value, limit)?;
        }
    }
    sources(&node.sources)?;
    let statement = normalized(&node.statement);
    let scope = normalized(node.scope.as_deref().unwrap_or_default());
    if let Some(duplicate) = graph.nodes().find(|other| {
        other.id != node.id
            && other.kind == node.kind
            && other.disposition == node.disposition
            && normalized(&other.statement) == statement
            && normalized(other.scope.as_deref().unwrap_or_default()) == scope
    }) {
        anyhow::bail!("statement and scope duplicate node {}", duplicate.id);
    }

    if node.status != Status::Proposed {
        required("decision reason", node.decision_reason.as_deref())?;
    }
    if node.kind == NodeKind::Claim {
        match node.origin {
            Some(Origin::Observation) => {
                ensure!(
                    node.sources.iter().any(located),
                    "observation requires a source with a locator"
                );
                if node.status == Status::Accepted {
                    ensure!(
                        node.sources
                            .iter()
                            .any(|source| matches!(source, SourceRef::Repository { .. })
                                && located(source)),
                        "accepted observation needs locatable repository evidence; external references remain pending"
                    );
                }
            }
            Some(Origin::Inference) => {
                ensure!(
                    graph
                        .relations(&node.id)
                        .any(|link| link.kind == LinkKind::DependsOn
                            && link.from == node.id
                            && link.to != node.id),
                    "inference requires a directed depends_on relation to a premise"
                );
            }
            _ => ensure!(
                node.status != Status::Accepted,
                "accepted claim requires an observation or inference"
            ),
        }
    }
    if let Some(disposition) = &node.disposition {
        ensure!(
            node.judgment_class.is_none(),
            "disposition judgments use no constraint, preference or experience class"
        );
        ensure!(
            graph
                .node(&disposition.target)
                .is_some_and(|target| target.kind == NodeKind::Claim),
            "disposition target must be an existing claim"
        );
        for (field, value) in [
            ("residual uncertainty", &disposition.residual),
            ("reopening condition", &disposition.reopen_when),
        ] {
            if let Some(value) = value {
                text(field, value, 256)?;
            }
        }
        match disposition.kind {
            DispositionKind::Closed => {
                required("closure scope", node.scope.as_deref())?;
                required("reopening condition", disposition.reopen_when.as_deref())?;
                ensure!(
                    node.sources.iter().any(located),
                    "closure requires a source with a locator"
                );
            }
            DispositionKind::Deferred => {}
            DispositionKind::Reopened => ensure!(
                disposition.previous.is_some()
                    && (disposition.trigger.is_some() || node.sources.iter().any(located)),
                "reopening requires a previous judgment and a cited source or trigger node"
            ),
        }
        if let Some(id) = &disposition.previous {
            ensure!(id != &node.id, "disposition cannot replace itself");
            let previous = graph
                .node(id)
                .with_context(|| format!("unknown previous judgment {id}"))?;
            ensure!(
                previous.status == Status::Accepted
                    && previous
                        .disposition
                        .as_ref()
                        .is_some_and(|previous| previous.target == disposition.target),
                "previous judgment must be an accepted disposition for the same claim"
            );
            if disposition.kind == DispositionKind::Reopened {
                ensure!(
                    previous
                        .disposition
                        .as_ref()
                        .is_some_and(|value| value.kind != DispositionKind::Reopened),
                    "reopening must refer to a closure or deferral"
                );
                if previous.scope.is_some() {
                    required("reopened scope", node.scope.as_deref())?;
                }
            } else if previous
                .disposition
                .as_ref()
                .is_some_and(|value| value.kind == DispositionKind::Closed)
            {
                ensure!(
                    disposition.trigger.is_some() || node.sources.iter().any(located),
                    "replacing a closure requires a cited source or trigger node"
                );
            }
            ensure!(
                graph.nodes().all(|other| other.id == node.id
                    || other.status != Status::Accepted
                    || other
                        .disposition
                        .as_ref()
                        .is_none_or(|other| other.previous.as_ref() != Some(id))),
                "disposition {id} already has a replacement"
            );
            let mut ancestor = Some(id.as_str());
            for _ in 0..graph.nodes().count() {
                let Some(id) = ancestor else {
                    break;
                };
                ensure!(id != node.id, "disposition replacement cycle");
                ancestor = graph
                    .node(id)
                    .and_then(|node| node.disposition.as_ref()?.previous.as_deref());
            }
            ensure!(ancestor.is_none(), "disposition replacement cycle");
        }
        if let Some(id) = &disposition.trigger {
            ensure!(
                id != &node.id && id != &disposition.target && graph.node(id).is_some(),
                "trigger must be an existing node distinct from the target and disposition"
            );
            let trigger = graph.node(id).context("missing trigger")?;
            ensure!(
                trigger.sources.iter().any(located)
                    || (trigger.kind == NodeKind::Judgment
                        && trigger.status == Status::Accepted
                        && trigger
                            .decision_reason
                            .as_deref()
                            .is_some_and(|reason| !reason.trim().is_empty())),
                "trigger needs a located source or a recorded accepted judgment"
            );
        }
    }
    Ok(())
}

pub(crate) fn link(link: &Link) -> Result<()> {
    text("relation reason", &link.reason, 256)?;
    sources(&link.sources)
}

fn sources(sources: &[SourceRef]) -> Result<()> {
    for source in sources {
        locator(source.locator())?;
        ensure!(
            !matches!(source, SourceRef::External { verified: true, .. }),
            "external sources must remain pending verification in ordinary records"
        );
    }
    Ok(())
}

pub(crate) fn locator(locator: Option<&str>) -> Result<()> {
    if let Some(locator) = locator {
        text("source locator", locator, 160)?;
    }
    Ok(())
}

pub(crate) fn located(source: &SourceRef) -> bool {
    source
        .locator()
        .is_some_and(|value| !value.trim().is_empty())
}

fn required(field: &str, value: Option<&str>) -> Result<()> {
    ensure!(
        value.is_some_and(|value| !value.trim().is_empty()),
        "{field} is required"
    );
    Ok(())
}

fn normalized(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text(field: &str, value: &str, limit: usize) -> Result<()> {
    ensure!(
        value.chars().count() <= limit,
        "{field} exceeds {limit} Unicode characters; cite the full material instead"
    );
    ensure!(
        !value.chars().any(char::is_control) && !value.contains(['\u{2028}', '\u{2029}']),
        "{field} must be one line of prose"
    );
    let trimmed = value.trim_start();
    let numbered = trimmed
        .split_once(['.', ')', '、'])
        .is_some_and(|(prefix, body)| {
            !prefix.is_empty()
                && prefix.bytes().all(|byte| byte.is_ascii_digit())
                && body.starts_with(char::is_whitespace)
        });
    ensure!(
        !["- ", "* ", "+ ", "|", "```", "• "]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
            && !numbered,
        "{field} must be prose; cite tables, lists and reports instead"
    );
    Ok(())
}
