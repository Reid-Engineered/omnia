//! Seeded circuit generator and minimizer boundary (placeholder owned by `EA3.1`, `EAD4`, `EATC5`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::{AccuracyCase, ContentDigest};

/// Deterministic configuration for seeded circuit generation (`EAD4`, `EATC5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratorConfig {
    pub generator_version: u32,
    pub seed: u64,
    pub shard_index: u32,
    pub shard_count: u32,
    pub case_count: u32,
}

/// One generated case paired with its deterministic identity metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedCaseRecord {
    pub case_index: u64,
    pub case_digest: ContentDigest,
    pub case: AccuracyCase,
}

/// Error returned by the seeded generator (`EA3.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerateError {
    NotImplemented,
    InvalidConfig(String),
}

impl fmt::Display for GenerateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("seeded circuit generator is not implemented yet (owned by EA3.1)")
            }
            Self::InvalidConfig(reason) => write!(f, "invalid generator config: {reason}"),
        }
    }
}

impl std::error::Error for GenerateError {}

/// Placeholder entry point returning [`GenerateError::NotImplemented`] until `EA3.1`.
pub fn generate_cases_stub(
    _config: &GeneratorConfig,
) -> Result<Vec<GeneratedCaseRecord>, GenerateError> {
    Err(GenerateError::NotImplemented)
}
