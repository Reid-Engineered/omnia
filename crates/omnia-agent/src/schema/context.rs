//! Request and response DTOs for the `context` operation (`CD9`, `CD10`, `CK15`).

use omnia_circuit::{CheckQuery, Format, RenderedView, ViewSpec};
use serde::{Deserialize, Serialize};

use super::DocId;

/// Output channel format requested for `context` views (section 9.1, `CD10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextFormat {
    Lines,
    Json,
}

impl From<ContextFormat> for Format {
    fn from(format: ContextFormat) -> Self {
        match format {
            ContextFormat::Lines => Self::Lines,
            ContextFormat::Json => Self::Json,
        }
    }
}

/// Parameters for an `outline` context view (`CD3`, `CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutlineViewArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Parameters for a `net` context view (`CK7`, `CK13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetViewArgs {
    pub name: String,
}

/// Parameters for a `focus` context view (section 9.1, `depth` in `1..=3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FocusViewArgs {
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
}

/// Parameters for a `since` context view (`CD6`, `CK8`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SinceViewArgs {
    pub revision: u64,
}

/// Parameters for a `findings` context view (`CD11`, `tier` in `0..=3`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingsViewArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
}

/// Parameters for a `path` context view (`CK7`, `CINV3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathViewArgs {
    pub from: String,
    pub to: String,
}

/// `check` form testing whether `pin` lies on `net`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckPinOnNetArgs {
    pub pin: String,
    pub net: String,
}

/// `check` form testing whether `a` and `b` share a net.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckShareNetArgs {
    pub a: String,
    pub b: String,
}

/// Parameters for a `check` context view (section 9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CheckViewArgs {
    PinOnNet(CheckPinOnNetArgs),
    ShareNet(CheckShareNetArgs),
}

impl CheckViewArgs {
    fn to_circuit(&self) -> CheckQuery {
        match self {
            Self::PinOnNet(a) => CheckQuery::PinOnNet {
                pin: a.pin.clone(),
                net: a.net.clone(),
            },
            Self::ShareNet(a) => CheckQuery::ShareNet {
                a: a.a.clone(),
                b: a.b.clone(),
            },
        }
    }
}

/// Parameters for a `text` context view (`CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextViewArgs {
    pub of: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// One view request inside `context.views` (`CD9`, `context-plan.md` section 9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ContextViewSpec {
    Outline(OutlineViewArgs),
    Cursor(String),
    Focus(FocusViewArgs),
    Net(NetViewArgs),
    Since(SinceViewArgs),
    Findings(FindingsViewArgs),
    Path(PathViewArgs),
    Check(CheckViewArgs),
    Text(TextViewArgs),
}

impl ContextViewSpec {
    /// Converts this wire view spec into `omnia_circuit::ViewSpec`.
    pub fn to_circuit(&self) -> ViewSpec {
        match self {
            Self::Outline(a) => ViewSpec::Outline {
                limit: a.limit.map(|l| l as usize),
            },
            Self::Cursor(cursor) => ViewSpec::Cursor {
                cursor: cursor.clone(),
            },
            Self::Focus(a) => ViewSpec::Focus {
                at: a.at.clone(),
                depth: a.depth,
            },
            Self::Net(a) => ViewSpec::Net {
                name: a.name.clone(),
            },
            Self::Since(a) => ViewSpec::Since {
                revision: a.revision,
            },
            Self::Findings(a) => ViewSpec::Findings {
                tier: a.tier,
                handle: a.handle.clone(),
            },
            Self::Path(a) => ViewSpec::Path {
                from: a.from.clone(),
                to: a.to.clone(),
            },
            Self::Check(a) => ViewSpec::Check(a.to_circuit()),
            Self::Text(a) => ViewSpec::Text {
                of: a.of.clone(),
                cursor: a.cursor.clone(),
            },
        }
    }
}

/// `context {doc_id, views, budget?, format?}` (`CD9`, `CK10`, `context-plan.md` section 9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextArgs {
    pub doc_id: DocId,
    pub views: Vec<ContextViewSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ContextFormat>,
}

/// Structured result of `context` (`CD10`, `CK15`, `context-plan.md` section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextResult {
    pub views: Vec<RenderedView>,
}
