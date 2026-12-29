//! Collection coverage — the difference between "we looked and found nothing"
//! and "we could not look".
//!
//! A [`Coverage`] value is attached at a stage boundary (branch diff, session
//! scan — later stages such as repository projects,
//! instructions, and ownership/CI adopt the same type as they are built). It is
//! deliberately not a generic wrapper around every value: one observation per
//! stage, next to that stage's result. Empty evidence with `available` coverage
//! is a successful empty observation; empty evidence with `failed` coverage is
//! a blind spot, and no claim — positive or negative — may be derived from it.
//!
//! Validation discovery already carries its provenance through
//! [`crate::validate::ValidationSource`]; it does not duplicate it here.

use serde::{Deserialize, Serialize};

/// How completely one collection stage observed its target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Coverage {
    pub status: CoverageStatus,
    /// Safe, human-readable diagnostic when the stage is not fully available.
    /// Never raw stderr — a short statement of what could not be observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What produced (or would have produced) the observation, e.g.
    /// `git diff --name-status` or `session marker scan`.
    pub source: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    /// The stage ran; its (possibly empty) result is a real observation.
    Available,
    /// The stage was partial or skipped for a stated reason; absence of
    /// evidence is not evidence of absence.
    Degraded,
    /// The stage failed; its result is a blind spot, not an observation.
    Failed,
}

impl Coverage {
    pub fn available(source: impl Into<String>) -> Self {
        Coverage {
            status: CoverageStatus::Available,
            reason: None,
            source: source.into(),
        }
    }

    pub fn degraded(source: impl Into<String>, reason: impl Into<String>) -> Self {
        Coverage {
            status: CoverageStatus::Degraded,
            reason: Some(reason.into()),
            source: source.into(),
        }
    }

    pub fn failed(source: impl Into<String>, reason: impl Into<String>) -> Self {
        Coverage {
            status: CoverageStatus::Failed,
            reason: Some(reason.into()),
            source: source.into(),
        }
    }

    /// Serde default for packets written before coverage existed: honestly
    /// degraded, never retroactively promoted to a real observation.
    pub fn unrecorded() -> Self {
        Coverage::degraded("unrecorded", "packet predates coverage reporting")
    }

    pub fn is_available(&self) -> bool {
        self.status == CoverageStatus::Available
    }
}

impl std::fmt::Display for CoverageStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            CoverageStatus::Available => "available",
            CoverageStatus::Degraded => "degraded",
            CoverageStatus::Failed => "failed",
        };
        formatter.write_str(label)
    }
}

/// The D-03 result vocabulary (X-3, ratified 2026-12-26; CL-02-T T-4): the
/// shape every NEW reader returns — `value + state + coverage + gaps +
/// input_snapshot + producer_version`. The v1 documents stay frozen (X-1);
/// these tokens ride only on new or shadow documents.
///
/// `state` describes the fact; `coverage` describes the read. They are
/// orthogonal, and unknown never maps to absent, empty, none, passed or
/// proven (the matrix rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)] // `Pending` is constructed by the T-4 liveness mapping, which no v1 surface consumes yet (X-3)
pub enum State {
    /// The source was asked and authoritatively has no such record.
    Absent,
    /// An authoritative, readable answer of zero items.
    Empty,
    /// The fact was read.
    Readable,
    /// The fact may resolve later — a stale heartbeat, a pending run.
    Pending,
    /// The value cannot be asserted from what was read.
    Unknown,
}

/// The D-03 coverage of a read (X-3): `complete` is a producer assertion,
/// never inferred by a consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage03 {
    Complete,
    Partial,
    Failed,
}

/// The kind of a structured gap (design §3.2; the contract's
/// `result_vocabulary.gap_kind`). Which kind maps to which situation is each
/// reader's choice — the per-consumer mapping is the contract's open OQ-6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)] // `Conflicting` is declared for the vocabulary; no reader constructs it yet
pub enum GapKind {
    Unreadable,
    Unsupported,
    Conflicting,
    Unavailable,
    Invalid,
    Incomplete,
}

/// A structured gap (design §3.2; X-6): safe identifiers only — no absolute
/// paths, no raw text, no machine names. A gap is evidence too, and is never
/// silently converted into absent, empty, none, passed or proven.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub kind: GapKind,
    /// The affected scope, as a safe identifier (`envelope-store`, a
    /// coverage `source` label).
    pub scope: String,
    /// What could not be read or asserted, in safe words.
    pub message: String,
}

/// The D-03 result shape (X-3): what every new reader returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// The readable result, if any.
    pub value: Option<serde_json::Value>,
    pub state: State,
    pub coverage: Coverage03,
    /// Ordered structured gaps.
    pub gaps: Vec<Gap>,
    /// The identities of the exact inputs read (T-2: ephemeral observations,
    /// hashed into the snapshot — never written).
    pub input_snapshot: Vec<String>,
    /// The reader's version.
    pub producer_version: String,
}

impl Reading {
    /// The exit code a command serving this reading takes (T-9, X-7): 0 when
    /// coverage is complete, 4 whenever it is not. No new exit codes.
    pub fn exit_code(&self) -> i32 {
        match self.coverage {
            Coverage03::Complete => 0,
            Coverage03::Partial | Coverage03::Failed => 4,
        }
    }
}

#[allow(dead_code)] // the D-03 mapping rides on new or shadow readers alone (X-3); pinned by tests
impl CoverageStatus {
    /// The D-03 coverage of a stage (T-4): available→complete,
    /// degraded→partial, failed→failed.
    pub fn d03(self) -> Coverage03 {
        match self {
            CoverageStatus::Available => Coverage03::Complete,
            CoverageStatus::Degraded => Coverage03::Partial,
            CoverageStatus::Failed => Coverage03::Failed,
        }
    }
}

#[allow(dead_code)] // the D-03 mapping rides on new or shadow readers alone (X-3); pinned by tests
impl Coverage {
    /// The D-03 coverage of this stage (T-4).
    pub fn d03(&self) -> Coverage03 {
        self.status.d03()
    }

    /// The structured gaps this stage carries into a D-03 result (T-4). A
    /// legacy [`Coverage::unrecorded`] import is a degraded stage, so it
    /// maps to partial coverage plus a said limitation gap (kind
    /// `incomplete`) — never a silent promotion to a real observation.
    pub fn d03_gaps(&self) -> Vec<Gap> {
        let kind = match self.status {
            CoverageStatus::Available => return Vec::new(),
            CoverageStatus::Degraded => GapKind::Incomplete,
            CoverageStatus::Failed => GapKind::Unreadable,
        };
        vec![Gap {
            kind,
            scope: self.source.clone(),
            message: self
                .reason
                .clone()
                .unwrap_or_else(|| format!("coverage {}", self.status)),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_serialize_snake_case() {
        let coverage = Coverage::failed("git diff", "spawn failed");
        let json = serde_json::to_value(&coverage).unwrap();
        assert_eq!(json["status"], "failed");
        assert_eq!(json["reason"], "spawn failed");
        assert_eq!(json["source"], "git diff");
    }

    #[test]
    fn available_omits_reason() {
        let json = serde_json::to_value(Coverage::available("scan")).unwrap();
        assert!(json.get("reason").is_none());
    }

    /// T-4: the coverage mapping — available→complete, degraded→partial,
    /// failed→failed.
    #[test]
    fn the_d03_coverage_mapping() {
        assert_eq!(CoverageStatus::Available.d03(), Coverage03::Complete);
        assert_eq!(CoverageStatus::Degraded.d03(), Coverage03::Partial);
        assert_eq!(CoverageStatus::Failed.d03(), Coverage03::Failed);
        assert_eq!(Coverage::available("scan").d03(), Coverage03::Complete);
        assert_eq!(
            Coverage::degraded("scan", "half read").d03(),
            Coverage03::Partial
        );
        assert_eq!(
            Coverage::failed("scan", "spawn failed").d03(),
            Coverage03::Failed
        );
    }

    /// T-4: a legacy `unrecorded()` import is partial plus a said limitation
    /// gap — never a silent promotion; a failed stage says its reason as an
    /// unreadable gap; an available stage carries no gap.
    #[test]
    fn the_d03_gaps_say_what_could_not_be_read() {
        assert!(Coverage::available("scan").d03_gaps().is_empty());

        let legacy = Coverage::unrecorded();
        assert_eq!(legacy.d03(), Coverage03::Partial);
        let gaps = legacy.d03_gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].kind, GapKind::Incomplete);
        assert_eq!(gaps[0].message, "packet predates coverage reporting");

        let failed = Coverage::failed("git diff", "spawn failed");
        let gaps = failed.d03_gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].kind, GapKind::Unreadable);
        assert_eq!(gaps[0].message, "spawn failed");
        assert_eq!(gaps[0].scope, "git diff");
    }

    /// T-9/X-7: a reader exits 4 whenever coverage is not complete; no new
    /// exit codes.
    #[test]
    fn a_reading_exits_4_unless_coverage_is_complete() {
        let reading = |coverage: Coverage03| Reading {
            value: None,
            state: State::Unknown,
            coverage,
            gaps: Vec::new(),
            input_snapshot: Vec::new(),
            producer_version: "toimija/test".to_string(),
        };
        assert_eq!(reading(Coverage03::Complete).exit_code(), 0);
        assert_eq!(reading(Coverage03::Partial).exit_code(), 4);
        assert_eq!(reading(Coverage03::Failed).exit_code(), 4);
    }

    /// X-3: the wire tokens are exactly the contract's result vocabulary.
    #[test]
    fn the_d03_tokens_serialize_as_the_contract_spells_them() {
        let state = serde_json::to_value(State::Unknown).unwrap();
        assert_eq!(state, "unknown");
        assert_eq!(serde_json::to_value(State::Absent).unwrap(), "absent");
        assert_eq!(serde_json::to_value(State::Empty).unwrap(), "empty");
        assert_eq!(serde_json::to_value(State::Readable).unwrap(), "readable");
        assert_eq!(serde_json::to_value(State::Pending).unwrap(), "pending");
        assert_eq!(
            serde_json::to_value(Coverage03::Complete).unwrap(),
            "complete"
        );
        assert_eq!(
            serde_json::to_value(Coverage03::Partial).unwrap(),
            "partial"
        );
        assert_eq!(serde_json::to_value(Coverage03::Failed).unwrap(), "failed");
        for (kind, spelled) in [
            (GapKind::Unreadable, "unreadable"),
            (GapKind::Unsupported, "unsupported"),
            (GapKind::Conflicting, "conflicting"),
            (GapKind::Unavailable, "unavailable"),
            (GapKind::Invalid, "invalid"),
            (GapKind::Incomplete, "incomplete"),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), spelled);
        }
    }
}
