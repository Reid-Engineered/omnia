//! `check` view: explicit yes/no answer and evidence for "pin X is on net Y" or "X and Y share
//! a net" (section 9.1, section 10).

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::graph::{Circuit, NetRow, PinRow};

use super::{Entity, Resolution, ViewError, cd18_net_ranks, handle::EntityKinds};

/// Query parameters for the `check` view (section 9.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckQuery {
    /// "Is pin `pin` on net `net`?"
    PinOnNet { pin: String, net: String },
    /// "Do `a` and `b` share a net?" (`a` and `b` may be pins or parts).
    ShareNet { a: String, b: String },
}

/// Resolved `check` targets for execution and cursor re-entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolvedCheck {
    PinOnNet {
        pin: PinRow,
        pin_net: NetRow,
        target_net: NetRow,
        matched: bool,
    },
    ShareNet {
        a: Entity,
        b: Entity,
        shared_nets: Vec<NetRow>,
        matched: bool,
    },
}

/// JSON row for the `check` view (supports `CK15` fragment splitting across `evidence_nets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRowJson {
    pub kind: Cow<'static, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    pub mode: Cow<'static, str>,
    pub matched: bool,
    pub left: String,
    pub right: String,
    pub evidence_nets: Vec<CheckNetEvidenceJson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckNetEvidenceJson {
    pub role: Cow<'static, str>,
    pub name: String,
    pub key: String,
    pub net_kind: Cow<'static, str>,
    pub pins: usize,
    pub hub: bool,
}

pub(crate) fn resolve_check(
    circuit: &Circuit,
    query: &CheckQuery,
) -> Result<ResolvedCheck, ViewError> {
    match query {
        CheckQuery::PinOnNet { pin, net } => {
            let pin_row = resolve_single_pin(circuit, pin)?;
            let target_net = super::net::resolve_net_handle(circuit, net)?;
            let pin_net = circuit.pin_net_row(pin_row);
            Ok(ResolvedCheck::PinOnNet {
                pin: pin_row,
                pin_net,
                target_net,
                matched: pin_net == target_net,
            })
        }
        CheckQuery::ShareNet { a, b } => {
            let ea = resolve_pin_or_part(circuit, a)?;
            let eb = resolve_pin_or_part(circuit, b)?;
            Ok(eval_share_net(circuit, ea, eb))
        }
    }
}

pub(crate) fn eval_share_net(circuit: &Circuit, a: Entity, b: Entity) -> ResolvedCheck {
    let net_ranks = cd18_net_ranks(circuit);
    let nets_of = |e: Entity| -> Vec<NetRow> {
        let mut out = Vec::new();
        match e {
            Entity::Pin(pr) => out.push(circuit.pin_net_row(pr)),
            Entity::Part(part_row) => {
                for pin_row in circuit.part_pin_rows(part_row) {
                    out.push(circuit.pin_net_row(pin_row));
                }
            }
            _ => unreachable!("share_net accepts Pin or Part"),
        }
        out.sort_unstable_by_key(|nr| net_ranks[nr.index()]);
        out.dedup();
        out
    };

    let nets_a = nets_of(a);
    let nets_b = nets_of(b);
    let mut shared = Vec::new();
    let mut ia = 0usize;
    let mut ib = 0usize;
    while ia < nets_a.len() && ib < nets_b.len() {
        match net_ranks[nets_a[ia].index()].cmp(&net_ranks[nets_b[ib].index()]) {
            std::cmp::Ordering::Less => ia += 1,
            std::cmp::Ordering::Greater => ib += 1,
            std::cmp::Ordering::Equal => {
                shared.push(nets_a[ia]);
                ia += 1;
                ib += 1;
            }
        }
    }

    let matched = !shared.is_empty();
    ResolvedCheck::ShareNet {
        a,
        b,
        shared_nets: shared,
        matched,
    }
}

fn resolve_single_pin(circuit: &Circuit, handle: &str) -> Result<PinRow, ViewError> {
    match circuit.resolve(handle, EntityKinds::PIN) {
        Resolution::One(Entity::Pin(row)) => Ok(row),
        Resolution::One(_) => unreachable!("EntityKinds::PIN only resolves to Pin"),
        Resolution::Many {
            candidate_count,
            candidates,
        } => Err(ViewError::AmbiguousHandle {
            query: handle.to_owned(),
            candidate_count,
            candidates,
        }),
        Resolution::None { suggestions } => Err(ViewError::UnknownHandle {
            query: handle.to_owned(),
            suggestions,
        }),
    }
}

fn resolve_pin_or_part(circuit: &Circuit, handle: &str) -> Result<Entity, ViewError> {
    match circuit.resolve(handle, EntityKinds::PIN.union(EntityKinds::PART)) {
        Resolution::One(entity) => Ok(entity),
        Resolution::Many {
            candidate_count,
            candidates,
        } => Err(ViewError::AmbiguousHandle {
            query: handle.to_owned(),
            candidate_count,
            candidates,
        }),
        Resolution::None { suggestions } => Err(ViewError::UnknownHandle {
            query: handle.to_owned(),
            suggestions,
        }),
    }
}
