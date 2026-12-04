use anyhow::Result;
use sci_git::{Link, Node, SemanticDiff, Trace};
use std::io::Write;

pub fn summary(node: &Node) -> String {
    format!(
        "{} [{} · {}] {}",
        node.id, node.kind, node.status, node.statement
    )
}

pub fn node(out: &mut dyn Write, node: &Node) -> Result<()> {
    writeln!(out, "{}", summary(node))?;
    for field in node_fields(node) {
        writeln!(out, "  {field}")?;
    }
    for source in &node.sources {
        writeln!(out, "  Source: {source}")?;
    }
    Ok(())
}

pub fn node_fields(node: &Node) -> Vec<String> {
    let mut fields = Vec::new();
    if let Some(origin) = node.origin {
        fields.push(format!("Origin: {origin}"));
    }
    if let Some(disposition) = &node.disposition {
        fields.push(format!(
            "Disposition: {} for {}",
            disposition.kind, disposition.target
        ));
        if let Some(id) = &disposition.previous {
            fields.push(format!("Replaces: {id}"));
        }
        if let Some(id) = &disposition.trigger {
            fields.push(format!("Trigger: {id}"));
        }
        if let Some(residual) = &disposition.residual {
            fields.push(format!("Residual uncertainty: {residual}"));
        }
        if let Some(condition) = &disposition.reopen_when {
            fields.push(format!("Reopen when: {condition}"));
        }
    }
    if let Some(scope) = &node.scope {
        fields.push(format!("Scope: {scope}"));
    }
    if let Some(class) = node.judgment_class {
        fields.push(format!("Judgment: {class}"));
    }
    if let Some(author) = &node.author {
        fields.push(format!("Author: {author}"));
    }
    if let Some(reason) = &node.decision_reason {
        fields.push(format!("Decision: {reason}"));
    }
    if let Some(reason) = &node.revision_reason {
        fields.push(format!("Revision: {reason}"));
    }
    fields
}

pub fn relation(out: &mut dyn Write, link: &Link) -> Result<()> {
    writeln!(
        out,
        "{}  {} —{}→ {}",
        link.id, link.from, link.kind, link.to
    )?;
    writeln!(out, "  {}", link.reason)?;
    for source in &link.sources {
        writeln!(out, "  Source: {source}")?;
    }
    Ok(())
}

pub fn trace(out: &mut dyn Write, trace: &Trace<'_>) -> Result<()> {
    writeln!(out, "{:?} · {}", trace.mode, trace.snapshot)?;
    if trace.nodes.is_empty() {
        writeln!(out, "No matching nodes.")?;
    }
    if !trace.dispositions.is_empty() {
        writeln!(out, "\nCurrent dispositions")?;
        for judgment in &trace.dispositions {
            node(out, judgment)?;
        }
    }
    for entry in &trace.nodes {
        writeln!(out)?;
        if entry.exploration {
            writeln!(out, "Exploration lead")?;
        }
        node(out, entry.node)?;
    }
    if !trace.relations.is_empty() {
        writeln!(out, "\nRelations")?;
    }
    for link in &trace.relations {
        relation(out, link)?;
    }
    if trace.truncated {
        writeln!(
            out,
            "\nContext truncated. Increase --depth or --limit to see more."
        )?;
    }
    Ok(())
}

pub fn diff(out: &mut dyn Write, diff: &SemanticDiff<'_>) -> Result<()> {
    writeln!(out, "{} → {}", diff.from, diff.to)?;
    if diff.nodes.is_empty() && diff.relations.is_empty() {
        writeln!(out, "No semantic changes.")?;
    }
    for change in &diff.nodes {
        writeln!(out, "\nNode {}", change.id)?;
        if let Some(item) = change.before {
            writeln!(out, "  - {}", serde_json::to_string(item)?)?;
        }
        if let Some(item) = change.after {
            writeln!(out, "  + {}", serde_json::to_string(item)?)?;
        }
    }
    for change in &diff.relations {
        writeln!(out, "\nRelation {}", change.id)?;
        if let Some(item) = change.before {
            writeln!(out, "  - {}", serde_json::to_string(item)?)?;
        }
        if let Some(item) = change.after {
            writeln!(out, "  + {}", serde_json::to_string(item)?)?;
        }
    }
    Ok(())
}
