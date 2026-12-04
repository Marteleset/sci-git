use anyhow::{Result, anyhow};
use sci_git::{Node, NodeKind, Origin, Repository, Status};

pub fn new_id(prefix: &str) -> Result<String> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("generate ID: {error}"))?;
    Ok(format!("{prefix}-{:016x}", u64::from_le_bytes(bytes)))
}

pub fn note(repo: &Repository, kind: NodeKind, statement: String) -> Result<Node> {
    let node = Node {
        id: new_id("note")?,
        kind,
        statement,
        scope: None,
        status: Status::Proposed,
        origin: (kind == NodeKind::Claim).then_some(Origin::Conjecture),
        disposition: None,
        judgment_class: None,
        author: None,
        decision_reason: None,
        revision_reason: None,
        sources: Vec::new(),
    };
    repo.add_node(&node)?;
    Ok(node)
}
