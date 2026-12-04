use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! keywords {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $label)] $variant,)+
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(match self { $(Self::$variant => $label,)+ })
            }
        }
    };
}

keywords!(NodeKind { Claim => "claim", Judgment => "judgment" });
keywords!(Status {
    Proposed => "proposed", Accepted => "accepted", Rejected => "rejected", Superseded => "superseded",
});
keywords!(JudgmentClass {
    Constraint => "constraint", Preference => "preference", Experience => "experience",
});
keywords!(LinkKind {
    Supports => "supports", Challenges => "challenges", DependsOn => "depends_on",
    Informs => "informs", Supersedes => "supersedes",
});
keywords!(Origin { Observation => "observation", Inference => "inference", Conjecture => "conjecture" });
keywords!(DispositionKind { Closed => "closed", Deferred => "deferred", Reopened => "reopened" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disposition {
    pub kind: DispositionKind,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_when: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    pub statement: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<Disposition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judgment_class: Option<JudgmentClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
}

impl Node {
    pub(crate) fn validate(&self) -> Result<()> {
        validate_id(&self.id)?;
        ensure!(!self.statement.trim().is_empty(), "node statement is empty");
        ensure!(
            self.kind == NodeKind::Judgment || self.judgment_class.is_none(),
            "only judgments can have a judgment class"
        );
        ensure!(
            self.kind == NodeKind::Claim || self.origin.is_none(),
            "only claims have an origin"
        );
        if let Some(disposition) = &self.disposition {
            ensure!(
                self.kind == NodeKind::Judgment,
                "only judgments record a disposition"
            );
            validate_id(&disposition.target)?;
            for id in disposition
                .previous
                .iter()
                .chain(disposition.trigger.iter())
            {
                validate_id(id)?;
            }
        }
        self.sources.iter().try_for_each(SourceRef::validate)
    }

    pub(crate) fn binding(&self) -> bool {
        self.judgment_class == Some(JudgmentClass::Constraint) && self.status == Status::Accepted
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: LinkKind,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
}

impl Link {
    pub(crate) fn validate(&self) -> Result<()> {
        validate_id(&self.id)?;
        validate_id(&self.from)?;
        validate_id(&self.to)?;
        ensure!(!self.reason.trim().is_empty(), "relation reason is empty");
        self.sources.iter().try_for_each(SourceRef::validate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceRef {
    Repository {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locator: Option<String>,
        #[serde(default)]
        verified: bool,
    },
    External {
        uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locator: Option<String>,
        #[serde(default)]
        verified: bool,
    },
}

impl SourceRef {
    pub(crate) fn locator(&self) -> Option<&str> {
        match self {
            Self::Repository { locator, .. } | Self::External { locator, .. } => locator.as_deref(),
        }
    }

    pub(crate) fn location(&self) -> &str {
        match self {
            Self::Repository { path, .. } => path,
            Self::External { uri, .. } => uri,
        }
    }

    pub fn with_locator(mut self, value: Option<String>) -> Self {
        match &mut self {
            Self::Repository { locator, .. } | Self::External { locator, .. } => *locator = value,
        }
        self
    }

    pub fn from_location(location: String) -> Self {
        if is_uri(&location) {
            Self::External {
                uri: location,
                locator: None,
                verified: false,
            }
        } else {
            Self::Repository {
                path: location,
                commit: None,
                blob: None,
                locator: None,
                verified: false,
            }
        }
    }

    pub const fn verified(&self) -> bool {
        match self {
            Self::Repository { verified, .. } | Self::External { verified, .. } => *verified,
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Repository {
                path, commit, blob, ..
            } => {
                ensure!(
                    !path.chars().any(char::is_control)
                        && !path.contains(['\\', ':'])
                        && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
                    "invalid repository-relative path {path:?} (use / as the separator)"
                );
                for oid in commit.iter().chain(blob.iter()) {
                    ensure!(
                        matches!(oid.len(), 40 | 64)
                            && oid
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                        "expected a full lowercase Git object ID, got {oid:?}"
                    );
                }
            }
            Self::External { uri, .. } => ensure!(is_uri(uri), "invalid URI {uri:?}"),
        }
        Ok(())
    }
}

impl fmt::Display for SourceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (locator, verified) = match self {
            Self::Repository {
                path,
                commit,
                blob,
                locator,
                verified,
            } => {
                write!(f, "{path}")?;
                if let Some(commit) = commit {
                    write!(f, " @ {commit}")?;
                }
                if let Some(blob) = blob {
                    write!(f, " (blob {blob})")?;
                }
                (locator, verified)
            }
            Self::External {
                uri,
                locator,
                verified,
            } => {
                write!(f, "{uri}")?;
                (locator, verified)
            }
        };
        if let Some(locator) = locator {
            write!(f, " · {locator}")?;
        }
        write!(
            f,
            " [{}]",
            if *verified {
                "verified"
            } else {
                "pending verification"
            }
        )
    }
}

pub(crate) fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.starts_with(|ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')),
        "invalid ID {id:?} (use lowercase ASCII letters, digits, hyphens and underscores, starting with a letter or digit)"
    );
    Ok(())
}

pub(crate) fn validate_commit_id(id: &str) -> Result<()> {
    ensure!(
        matches!(id.len(), 40 | 64)
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "expected a full lowercase Git object ID, got {id:?}"
    );
    Ok(())
}

fn is_uri(value: &str) -> bool {
    value.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.len() > 1
            && scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            && !rest.is_empty()
            && !rest.contains(|ch: char| ch.is_whitespace() || ch == '\\')
    })
}
