//! The CL-01 canonical form and toimija's observation/intent/handover
//! envelopes (CL-02-T T-1…T-3, T-8, ratified 2026-12-28).
//!
//! The canonical form is the one the owner chose at the 2026-12-28 contract
//! review (false-brain `agent-tooling/contracts/envelope.v1.md` §2 and §9,
//! OQ-1…OQ-5), adopted verbatim from sykli (`src/canonical.rs`) and mirrored
//! from ohjaa's landed `src/envelope.rs` (CL-02-O, PR #148):
//!
//! - the canonical bytes are **exactly serde_json's compact serialization**
//!   of the code-point-sorted value (OQ-1) — serde_json's map is a BTreeMap,
//!   so keys sort at every depth with no producer-side choice;
//! - **duplicate keys are rejected** at every depth, never last-wins, and
//!   **all floating-point numbers are rejected** (OQ-1), by the `Unique`
//!   visitor below and by a producer-side guard in [`canonical`];
//! - a document that is not valid UTF-8 is not a canonical document (T-8:
//!   strict decode, a said gap — never U+FFFD, never silent omission);
//! - the identity is **`sha256:<64 lowercase hex>`** over
//!   `domain ‖ 0x00 ‖ canonical bytes`, the domain being the schema ID string
//!   (OQ-2); the `id` field is **excluded from its own hash input**, and
//!   `previous`, `coverage` and attestation sit **inside** the hashed bytes
//!   (OQ-3);
//! - non-UTF-8 payload bytes travel as a JSON array of byte integers 0…255
//!   (OQ-5), never as a lossy string.
//!
//! On top of that form sit toimija's three schemas (T-1):
//!
//! - [`OBSERVATION_SCHEMA`] `toimija-observation.v1` — **ephemeral** (T-2): an
//!   in-memory value whose identity is hashed into a result's input snapshot.
//!   Never written: no store accepts it ([`write_envelope`] refuses it).
//! - [`INTENT_SCHEMA`] `toimija-intent.v1` and [`HANDOVER_SCHEMA`]
//!   `toimija-handover.v1` — **durable** (T-2/T-3): content-addressed files
//!   at `<common>/.toimija/envelopes/<schema>/<id>.json`, written through
//!   [`crate::owned`] like the handovers — **not** the occurrence store,
//!   whose BUDGET=200 prune would delete history (X-4, ARC-004).
//!
//! The envelopes carry **safe identifiers only** (X-6): no absolute paths,
//! no raw text, no machine names. The intent text and the handover notes
//! travel as SHA-256 content digests; the text itself stays in the session
//! marker and the handover file, which are the existing artifacts and never
//! change (X-1). Existing identity domains and artifacts are untouched.
//!
//! Durable writes ride the default-off env shadow [`ENVELOPES_ENV`] (X-2: no
//! producer switch in CL-02; mirrors sykli's `SYKLI_COMMIT_STATUS_V2=1`).
//! The producer switch stays a separate explicit decision.
//!
//! The golden digests of the contract's conformance vectors
//! (`envelope.v1.vectors.json`, group `golden`) are pinned as test vectors
//! below, under their own domain `false-protocol/envelope.v1`, so this
//! implementation is checked against the contract's own bytes.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::coverage::{Coverage03, Gap, GapKind, Reading, State};

/// The schema ID of the ephemeral observation (T-1/T-2); also its identity
/// domain (OQ-2: the domain is the schema ID string).
pub const OBSERVATION_SCHEMA: &str = "toimija-observation.v1";

/// The schema ID of the durable intent envelope (T-1/T-2).
pub const INTENT_SCHEMA: &str = "toimija-intent.v1";

/// The schema ID of the durable handover envelope (T-1/T-2).
pub const HANDOVER_SCHEMA: &str = "toimija-handover.v1";

/// The producer domain of every envelope toimija emits.
pub const PRODUCER_DOMAIN: &str = "false-systems/toimija";

/// Where a clone keeps its durable envelopes, relative to its common git
/// dir (T-3): `<common>/.toimija/envelopes/<schema>/<id>.json`.
pub const ENVELOPES_DIR: &str = ".toimija/envelopes";

/// The env opt-in shadow gate for durable envelope writes (T-2/T-3, X-2):
/// default off; `=1` makes `toimija intent` and `toimija handover` also
/// write their durable envelopes. Mirrors sykli's `SYKLI_COMMIT_STATUS_V2=1`.
/// Read at the command surface, never deep in a reader, so tests pass the
/// choice explicitly.
pub const ENVELOPES_ENV: &str = "TOIMIJA_ENVELOPES_V1";

/// Whether durable envelope writes are emitted (X-2): the env opt-in
/// shadow, default off.
pub fn envelopes_shadow() -> bool {
    std::env::var_os(ENVELOPES_ENV).is_some_and(|value| value == "1")
}

fn err(e: impl fmt::Display) -> String {
    e.to_string()
}

// serde_json::Value normally keeps the last duplicate key. Reject duplicates
// before deserializing any identity-bearing document, including nested maps,
// and reject every floating-point number: the visitor implements no
// `visit_f64` (mirroring sykli `src/canonical.rs`).
struct Unique(Value);
impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON without duplicate keys or floating-point identities")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Unique, M::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, value)) = map.next_entry::<String, Unique>()? {
                    if values.insert(key.clone(), value.0).is_some() {
                        return Err(serde::de::Error::custom(format!("duplicate key {key:?}")));
                    }
                }
                Ok(Unique(Value::Object(values)))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Unique, S::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<Unique>()? {
                    values.push(value.0);
                }
                Ok(Unique(Value::Array(values)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(Value::String(v.into())))
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// Decode JSON, rejecting duplicate keys (nested included), floating-point
/// numbers and invalid UTF-8 — never repaired into a different valid-looking
/// document (T-8: strict, never lossy).
pub fn decode(bytes: &[u8]) -> Result<Value, String> {
    let value: Unique = serde_json::from_slice(bytes).map_err(err)?;
    Ok(value.0)
}

/// The producer-side guard of OQ-1: a canonical document carries no
/// floating-point number, at any depth.
fn reject_floats(value: &Value) -> Result<(), String> {
    match value {
        Value::Number(number) if number.is_f64() => {
            Err("a floating-point number in a canonical document".to_owned())
        }
        Value::Array(values) => {
            for value in values {
                reject_floats(value)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for value in map.values() {
                reject_floats(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Canonical bytes: sorted object keys at every depth, no insignificant
/// whitespace — exactly serde_json's compact serialization of the value
/// (OQ-1). Floating-point numbers are rejected (OQ-1).
pub fn canonical(value: &Value) -> Result<Vec<u8>, String> {
    reject_floats(value)?;
    serde_json::to_vec(value).map_err(err)
}

/// The value without its `id` field: the hash input (OQ-3 — a hash over bytes
/// containing itself would be circular).
pub fn without_id(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut map = map.clone();
            map.remove("id");
            Value::Object(map)
        }
        other => other.clone(),
    }
}

/// Whether `text` is an envelope id: `sha256:` and 64 lowercase hex digits.
pub fn valid_id(text: &str) -> bool {
    let Some(hex) = text.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The bare SHA-256 of `bytes` as `sha256:<64 lowercase hex>`, for content
/// identities that are not envelope ids (an input snapshot's observation
/// hashes, a note's content digest).
pub fn content_digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// The domain-separated identity (OQ-2+OQ-3): `sha256:<64 lowercase hex>`
/// over `domain ‖ 0x00 ‖ canonical bytes` of the value **without** its `id`
/// field; `previous`, `coverage` and attestation sit inside the hashed bytes.
pub fn identity(domain: &str, value: &Value) -> Result<String, String> {
    let mut bytes = domain.as_bytes().to_vec();
    bytes.push(0);
    bytes.extend(canonical(&without_id(value))?);
    Ok(content_digest(&bytes))
}

/// Why an envelope was refused at read time — classified so a reader maps it
/// to the right gap kind (X-5: an unsupported schema fails closed as a said
/// `unsupported` gap, never a silent downgrade, never an empty success).
#[derive(Debug)]
pub enum Refused {
    /// Not canonical JSON: malformed, duplicate keys, floats, or invalid
    /// UTF-8 (T-8: never repaired, never lossy).
    NotCanonical(String),
    /// A well-formed document naming another schema, or none.
    UnsupportedSchema,
    /// The id is missing, malformed, or does not match the contents.
    BadIdentity(String),
}

/// Read a stored envelope: strict decode, the schema match, a well-formed id,
/// and the id recomputed over the canonical bytes without the id field. Any
/// failure means the envelope is corrupt or foreign — quarantined by the
/// reader as a said gap, never silently promoted and never silently dropped
/// (ARC-009/D-13, X-5).
pub fn verify(bytes: &[u8], schema: &str) -> Result<Value, Refused> {
    let value = decode(bytes).map_err(Refused::NotCanonical)?;
    let object = value
        .as_object()
        .ok_or_else(|| Refused::NotCanonical("an envelope is a JSON object".to_owned()))?;
    match object.get("schema").and_then(Value::as_str) {
        Some(found) if found == schema => {}
        _ => return Err(Refused::UnsupportedSchema),
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Refused::BadIdentity("no id field".to_owned()))?;
    if !valid_id(id) {
        return Err(Refused::BadIdentity(format!("invalid id {id:?}")));
    }
    let expected = identity(schema, &value).map_err(Refused::NotCanonical)?;
    if id != expected {
        return Err(Refused::BadIdentity(format!(
            "id {id:?} does not match the envelope's contents"
        )));
    }
    Ok(value)
}

/// Now as an RFC 3339 UTC timestamp with second precision, the shape the
/// contract's golden envelopes carry (`2026-12-28T12:00:00Z`).
pub fn now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let (year, month, day) = civil_from_days(days);
    let of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        (of_day % 3600) / 60,
        of_day % 60
    )
}

/// Civil-from-days (proleptic Gregorian) — the same algorithm
/// [`crate::work::utc_minute`] uses.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// An ephemeral observation (T-2): what a read saw, **in memory only**. Its
/// identity is hashed into a result's input snapshot; it is never written —
/// no store accepts the observation schema ([`write_envelope`] refuses it,
/// pinned by test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// What kind of read this was (`envelope-read`).
    pub kind: &'static str,
    /// What produced it — a safe label (the schema read).
    pub source: String,
    /// The content digest of what was observed.
    pub content_sha256: String,
}

/// The observation as a canonical value under the observation schema.
pub fn observation_value(observation: &Observation) -> Value {
    let mut value = Map::new();
    value.insert(
        "content_sha256".to_owned(),
        Value::String(observation.content_sha256.clone()),
    );
    value.insert(
        "kind".to_owned(),
        Value::String(observation.kind.to_owned()),
    );
    value.insert(
        "schema".to_owned(),
        Value::String(OBSERVATION_SCHEMA.to_owned()),
    );
    value.insert(
        "source".to_owned(),
        Value::String(observation.source.clone()),
    );
    Value::Object(value)
}

/// The input snapshot of a set of observations (T-2): their domain-separated
/// identities. The observations themselves stay in memory and are never
/// written.
pub fn input_snapshot(observations: &[Observation]) -> Result<Vec<String>, String> {
    observations
        .iter()
        .map(|observation| identity(OBSERVATION_SCHEMA, &observation_value(observation)))
        .collect()
}

/// A session's intent declaration, as the durable envelope records it
/// (T-1/T-2). Safe identifiers only (X-6): the intent text and the declared
/// name and role travel as content digests — a label is human-typed text
/// that can be an absolute path, so nothing human-typed enters an envelope
/// verbatim; the texts themselves stay in the session marker, which is
/// machine-local and removed when the session ends. The timestamps are the
/// caller's, so a test pins them; both sit inside the hashed bytes (OQ-3).
pub struct Intent<'a> {
    /// The session that declared it (the subject).
    pub session: &'a str,
    /// The declared name and role as content digests, when declared.
    pub name_sha256: Option<String>,
    pub role_sha256: Option<String>,
    /// The content digest of the declared intent text.
    pub intent_sha256: String,
    /// The ids of the current head envelopes of the same subject, which this
    /// envelope links forward; empty for the first.
    pub previous: Vec<String>,
    pub observed_at: &'a str,
    pub recorded_at: &'a str,
}

/// A handover, as the durable envelope records it (T-1/T-2). Safe identifiers
/// only (X-6): the notes travel as content digests; the text itself stays in
/// the clone's handover file, the existing artifact (X-1).
pub struct HandoverNote<'a> {
    /// The work (branch) the handover belongs to (the subject).
    pub branch: &'a str,
    /// HEAD when it was written, when known.
    pub head: Option<&'a str>,
    /// Unix seconds it was written.
    pub written_at: u64,
    /// Content digests of the notes, each present only when the note is.
    pub unfinished_sha256: Option<String>,
    pub next_sha256: Option<String>,
    pub surprised_sha256: Option<String>,
    /// The ids of the current head envelopes of the same subject, which this
    /// envelope links forward; empty for the first.
    pub previous: Vec<String>,
    pub observed_at: &'a str,
    pub recorded_at: &'a str,
}

/// Build the intent envelope: the value with its `id` field, and the
/// canonical bytes to store (mirrors ohjaa's `decision_envelope`).
pub fn intent_envelope(intent: &Intent) -> Result<(Value, Vec<u8>), String> {
    let mut payload = Map::new();
    payload.insert(
        "intent_sha256".to_owned(),
        Value::String(intent.intent_sha256.clone()),
    );
    if let Some(digest) = &intent.name_sha256 {
        payload.insert("name_sha256".to_owned(), Value::String(digest.clone()));
    }
    if let Some(digest) = &intent.role_sha256 {
        payload.insert("role_sha256".to_owned(), Value::String(digest.clone()));
    }
    let mut subject = Map::new();
    subject.insert("id".to_owned(), Value::String(intent.session.to_owned()));
    subject.insert("type".to_owned(), Value::String("session".to_owned()));
    envelope(
        INTENT_SCHEMA,
        subject,
        payload,
        &intent.previous,
        intent.observed_at,
        intent.recorded_at,
    )
}

/// Build the handover envelope: the value with its `id` field, and the
/// canonical bytes to store.
pub fn handover_envelope(note: &HandoverNote) -> Result<(Value, Vec<u8>), String> {
    let mut payload = Map::new();
    if let Some(head) = note.head {
        payload.insert("head".to_owned(), Value::String(head.to_owned()));
    }
    if let Some(digest) = &note.unfinished_sha256 {
        payload.insert(
            "unfinished_sha256".to_owned(),
            Value::String(digest.clone()),
        );
    }
    if let Some(digest) = &note.next_sha256 {
        payload.insert("next_sha256".to_owned(), Value::String(digest.clone()));
    }
    if let Some(digest) = &note.surprised_sha256 {
        payload.insert("surprised_sha256".to_owned(), Value::String(digest.clone()));
    }
    payload.insert("written_at".to_owned(), Value::from(note.written_at));
    let mut subject = Map::new();
    subject.insert("id".to_owned(), Value::String(note.branch.to_owned()));
    subject.insert("type".to_owned(), Value::String("work".to_owned()));
    envelope(
        HANDOVER_SCHEMA,
        subject,
        payload,
        &note.previous,
        note.observed_at,
        note.recorded_at,
    )
}

/// The shared envelope assembly (mirrors ohjaa's `decision_envelope`): the
/// value with its `id` field, and the canonical bytes to store (the compact
/// serialization of the sorted value, `id` included). The id is computed over
/// the value without the `id` field (OQ-3), so adding it changes nothing.
fn envelope(
    schema: &str,
    subject: Map<String, Value>,
    payload: Map<String, Value>,
    previous: &[String],
    observed_at: &str,
    recorded_at: &str,
) -> Result<(Value, Vec<u8>), String> {
    let mut producer = Map::new();
    producer.insert(
        "domain".to_owned(),
        Value::String(PRODUCER_DOMAIN.to_owned()),
    );
    producer.insert(
        "instance".to_owned(),
        Value::String(format!("toimija/{}", env!("CARGO_PKG_VERSION"))),
    );
    let mut coverage = Map::new();
    coverage.insert("gaps".to_owned(), Value::Array(Vec::new()));
    coverage.insert("state".to_owned(), Value::String("complete".to_owned()));
    let mut value = Map::new();
    value.insert("coverage".to_owned(), Value::Object(coverage));
    value.insert(
        "observed_at".to_owned(),
        Value::String(observed_at.to_owned()),
    );
    value.insert("payload".to_owned(), Value::Object(payload));
    if !previous.is_empty() {
        value.insert(
            "previous".to_owned(),
            Value::Array(
                previous
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );
    }
    value.insert("producer".to_owned(), Value::Object(producer));
    value.insert(
        "recorded_at".to_owned(),
        Value::String(recorded_at.to_owned()),
    );
    value.insert("schema".to_owned(), Value::String(schema.to_owned()));
    value.insert("subject".to_owned(), Value::Object(subject));
    let mut value = Value::Object(value);
    let id = identity(schema, &value)?;
    value
        .as_object_mut()
        .expect("the envelope is an object")
        .insert("id".to_owned(), Value::String(id));
    let bytes = canonical(&value)?;
    Ok((value, bytes))
}

/// The file name of an envelope: its id, so the store is content-addressed
/// and every envelope is a new immutable file, never an edit (ARC-004).
pub fn file_name(id: &str) -> String {
    format!("{id}.json")
}

/// Where one envelope lives (T-3): `<common>/.toimija/envelopes/<schema>/<id>.json`.
pub fn envelope_path(common: &Path, schema: &str, id: &str) -> PathBuf {
    common.join(ENVELOPES_DIR).join(schema).join(file_name(id))
}

/// The outcome of a durable write: the envelope's id, and whether this call
/// actually wrote the file. `written` is false when an identical file
/// already held the same bytes — a rollback guard must not remove what it
/// did not write, which may be another writer's published envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub id: String,
    pub written: bool,
}

/// Write a durable envelope (T-2/T-3): content-addressed at
/// [`envelope_path`], through [`crate::owned`] like the handovers — never the
/// occurrence store, whose BUDGET=200 prune would delete history (X-4,
/// ARC-004). Returns the envelope's id and whether the file was written.
///
/// The observation schema is refused (T-2: observations are never written),
/// and so is any schema that is not a durable toimija envelope (X-5: fail
/// closed). A path that already holds bytes that are not its name's content
/// identity is corrupt — refused, never overwritten; identical bytes are
/// already stored and return the same id with `written: false`. The reader
/// quarantines an envelope whose `previous` names a predecessor the store
/// does not hold, so a writer that links heads from a whole read (as the
/// command wiring does) never produces one.
pub fn write_envelope(common: &Path, schema: &str, value: &Value) -> Result<Written, String> {
    match schema {
        INTENT_SCHEMA | HANDOVER_SCHEMA => {}
        OBSERVATION_SCHEMA => {
            return Err(format!(
                "{OBSERVATION_SCHEMA} is ephemeral: observations are hashed into the input \
                 snapshot and never written (T-2)"
            ));
        }
        other => {
            return Err(format!(
                "schema {other:?} is not a durable toimija envelope schema (X-5)"
            ));
        }
    }
    if value.get("schema").and_then(Value::as_str) != Some(schema) {
        return Err(format!(
            "the envelope value does not name schema {schema:?}"
        ));
    }
    let id = identity(schema, value)?;
    let mut stored = without_id(value);
    stored
        .as_object_mut()
        .ok_or_else(|| "an envelope is a JSON object".to_owned())?
        .insert("id".to_owned(), Value::String(id.clone()));
    let bytes = canonical(&stored)?;
    let path = envelope_path(common, schema, &id);
    let dir = path
        .parent()
        .ok_or_else(|| "an envelope path has a parent".to_owned())?;
    crate::owned::ensure_dir(common, dir).map_err(err)?;
    if let Ok(existing) = std::fs::read(&path) {
        if existing == bytes {
            return Ok(Written { id, written: false });
        }
        return Err(format!(
            "{} holds bytes that are not its name's content identity",
            path.display()
        ));
    }
    crate::owned::replace(common, &path, &bytes).map_err(err)?;
    Ok(Written { id, written: true })
}

/// The reader's version, recorded beside every reading (D-03).
pub const READER_VERSION: &str = concat!("toimija-envelope-reader/", env!("CARGO_PKG_VERSION"));

/// Read a schema's store (T-3) as the D-03 result shape (X-3): the verified
/// envelopes, the state of the fact, the coverage of the read, the structured
/// gaps, the input snapshot, and the reader's version.
///
/// - A store that was asked and holds no envelopes is an authoritative
///   answer: `absent` when the store itself is not there, `empty` when it is
///   there and holds none — never a failure, never conflated.
/// - A `.json` file that fails verification is a said gap (X-5): `unsupported`
///   when it names another schema, `unreadable` otherwise — quarantined,
///   never silently promoted, never silently dropped (ARC-009/D-13). The
///   readable portion is retained.
/// - Entries that are not `.json` files are not envelopes and are not read
///   (a store holds `<id>.json` files; anything else — a `.DS_Store`, say —
///   is not one).
/// - Each file read is an ephemeral observation (T-2): in memory only, its
///   identity hashed into the reading's input snapshot.
///
/// Gap messages are safe fixed text (X-6): no paths, no document-derived
/// strings.
pub fn read_store(common: &Path, schema: &str) -> Reading {
    let dir = common.join(ENVELOPES_DIR).join(schema);
    let scope = "envelope-store".to_string();
    let gap = |kind: GapKind, message: &'static str| Gap {
        kind,
        scope: scope.clone(),
        message: message.to_string(),
    };
    let failed = |gaps: Vec<Gap>| Reading {
        value: None,
        state: State::Unknown,
        coverage: Coverage03::Failed,
        gaps,
        input_snapshot: Vec::new(),
        producer_version: READER_VERSION.to_string(),
    };
    match crate::owned::dir_exists(common, &dir) {
        Ok(false) => {
            return Reading {
                value: Some(Value::Array(Vec::new())),
                state: State::Absent,
                coverage: Coverage03::Complete,
                gaps: Vec::new(),
                input_snapshot: Vec::new(),
                producer_version: READER_VERSION.to_string(),
            };
        }
        Ok(true) => {}
        Err(_) => {
            return failed(vec![gap(
                GapKind::Unreadable,
                "the envelope store could not be inspected",
            )]);
        }
    }
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => {
            return failed(vec![gap(
                GapKind::Unreadable,
                "the envelope store could not be listed",
            )]);
        }
    };
    let mut envelopes: Vec<Value> = Vec::new();
    let mut gaps: Vec<Gap> = Vec::new();
    let mut snapshot: Vec<String> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            gaps.push(gap(
                GapKind::Unreadable,
                "an envelope store entry could not be listed",
            ));
            continue;
        };
        // What the entry itself is, never what a link leads to: a link among
        // the envelopes is said and not read (mirrors ohjaa's store reader).
        match entry.file_type() {
            Ok(kind) if kind.is_symlink() => {
                gaps.push(gap(
                    GapKind::Unavailable,
                    "a link among the envelopes, not read",
                ));
                continue;
            }
            Ok(_) => {}
            Err(_) => {
                gaps.push(gap(
                    GapKind::Unreadable,
                    "an envelope store entry could not be inspected",
                ));
                continue;
            }
        }
        let path = entry.path();
        // Dotfiles and non-.json entries are not envelopes and are not read
        // (a store holds `<id>.json` files; anything else — a `.DS_Store`,
        // say — is not one).
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if path.extension() != Some(std::ffi::OsStr::new("json")) {
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                gaps.push(gap(
                    GapKind::Unreadable,
                    "an envelope file could not be read",
                ));
                continue;
            }
        };
        // T-2: the read is an ephemeral observation — in memory only, its
        // identity hashed into the input snapshot, never written.
        let observation = Observation {
            kind: "envelope-read",
            source: schema.to_string(),
            content_sha256: content_digest(&bytes),
        };
        if let Ok(ids) = input_snapshot(&[observation]) {
            snapshot.extend(ids);
        }
        match verify(&bytes, schema) {
            Ok(value) => {
                // Content-addressed: the file is named by its content
                // identity. A file whose name disagrees with the id its
                // contents verify to is quarantined, not read as that id.
                let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
                let named = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == file_name(id));
                if named {
                    envelopes.push(value);
                } else {
                    gaps.push(gap(
                        GapKind::Invalid,
                        "an envelope file is not named by its content identity",
                    ));
                }
            }
            Err(refused) => {
                // The detailed local diagnostic is logged; the gap itself
                // carries safe fixed text only (X-6).
                match &refused {
                    Refused::UnsupportedSchema => gaps.push(gap(
                        GapKind::Unsupported,
                        "an envelope in the store names another schema",
                    )),
                    Refused::NotCanonical(detail) => {
                        warn!(
                            event = "toimija.envelope.not_canonical",
                            schema = schema,
                            detail = %detail
                        );
                        gaps.push(gap(
                            GapKind::Unreadable,
                            "an envelope in the store is not canonical JSON",
                        ));
                    }
                    Refused::BadIdentity(detail) => {
                        warn!(
                            event = "toimija.envelope.bad_identity",
                            schema = schema,
                            detail = %detail
                        );
                        gaps.push(gap(
                            GapKind::Unreadable,
                            "an envelope in the store does not match its content identity",
                        ));
                    }
                }
            }
        }
    }
    // A verified envelope that names a predecessor the store does not hold
    // is a broken chain: said as a gap, never reported as complete (X-5).
    // The store is append-only and never pruned (T-3), so a missing
    // predecessor means corruption or a hand-made file. Only ids of
    // verified, correctly named envelopes count as held — and a predecessor
    // must share the naming envelope's subject key: a chain that crosses
    // subjects is malformed, said as a gap rather than reported complete
    // (review finding: the check accepted an envelope of a different subject
    // as a valid predecessor, so a malformed chain reported complete coverage
    // and received further writes).
    let held: std::collections::BTreeMap<&str, Option<String>> = envelopes
        .iter()
        .filter_map(|value| {
            value
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, subject_key(value)))
        })
        .collect();
    for value in &envelopes {
        let subject = subject_key(value);
        if let Some(Value::Array(previous)) = value.get("previous") {
            for id in previous {
                if let Some(id) = id.as_str()
                    && valid_id(id)
                {
                    match held.get(id) {
                        None => gaps.push(gap(
                            GapKind::Unreadable,
                            "an envelope names a predecessor the store does not hold",
                        )),
                        Some(predecessor) if *predecessor != subject => gaps.push(gap(
                            GapKind::Invalid,
                            "an envelope names a predecessor of a different subject",
                        )),
                        _ => {}
                    }
                }
            }
        }
    }
    let (state, coverage, value) = match (gaps.is_empty(), envelopes.is_empty()) {
        (true, true) => (
            State::Empty,
            Coverage03::Complete,
            Some(Value::Array(envelopes)),
        ),
        (true, false) => (
            State::Readable,
            Coverage03::Complete,
            Some(Value::Array(envelopes)),
        ),
        (false, false) => (
            State::Unknown,
            Coverage03::Partial,
            Some(Value::Array(envelopes)),
        ),
        (false, true) => (State::Unknown, Coverage03::Failed, None),
    };
    Reading {
        value,
        state,
        coverage,
        gaps,
        input_snapshot: snapshot,
        producer_version: READER_VERSION.to_string(),
    }
}

/// The subject key of an envelope value: its type, scope and identifier
/// joined, so envelopes of the same subject group together and typed
/// subjects with the same identifier string never merge (the contract's
/// `subject_identity` group). `None` when the value has no readable subject.
pub fn subject_key(value: &Value) -> Option<String> {
    let subject = value.get("subject")?.as_object()?;
    let kind = subject.get("type")?.as_str()?;
    let id = subject.get("id")?.as_str()?;
    let scope = subject.get("scope").and_then(Value::as_str).unwrap_or("");
    Some(format!("{kind}:{scope}:{id}"))
}

/// One envelope read from a store, reduced to what the DAG needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub id: String,
    pub subject: String,
    pub previous: Vec<String>,
}

/// The `Seen` of a verified envelope value. An envelope whose subject
/// cannot be read, or whose `previous` holds an entry that is not an
/// envelope id, is refused: a reader quarantines it with a said gap rather
/// than silently filtering what it cannot read (OQ-6 remains open on the
/// exact mapping).
pub fn seen(value: &Value) -> Result<Seen, String> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "no id field".to_owned())?
        .to_owned();
    let subject = subject_key(value).ok_or_else(|| "no readable subject".to_owned())?;
    let previous = match value.get("previous") {
        None => Vec::new(),
        Some(Value::Array(ids)) => {
            let mut previous = Vec::new();
            for id in ids {
                match id.as_str().filter(|id| valid_id(id)) {
                    Some(id) => previous.push(id.to_owned()),
                    None => {
                        return Err("a previous entry that is not an envelope id".to_owned());
                    }
                }
            }
            previous
        }
        Some(_) => return Err("a previous field that is not an array".to_owned()),
    };
    Ok(Seen {
        id,
        subject,
        previous,
    })
}

/// The head ids of one subject among `seen`: the ids no other envelope of
/// the same subject names in its `previous`. One head is a chain; more than
/// one is a conflict of hand-made siblings, which a projector says rather
/// than picking a winner (ARC-005) — both are preserved, and a new envelope
/// links all of them forward rather than choosing between them.
pub fn heads_for(seen: &[Seen], subject: &str) -> Vec<String> {
    let mine: Vec<&Seen> = seen.iter().filter(|seen| seen.subject == subject).collect();
    let mut heads: Vec<String> = mine.iter().map(|seen| seen.id.clone()).collect();
    for seen in &mine {
        for previous in &seen.previous {
            heads.retain(|head| head != previous);
        }
    }
    heads.sort();
    heads.dedup();
    heads
}

/// The current heads of `subject` in a schema's store — only when the store
/// was read whole. A partial read refuses with the reading (X-5: fail
/// closed), so a writer never links `previous` from a store it could not
/// read whole; the caller says the gaps and exits with the reading's code
/// (T-9: the reader exits 4 whenever coverage is not complete).
pub fn heads(common: &Path, schema: &str, subject: &str) -> Result<Vec<String>, Reading> {
    let mut reading = read_store(common, schema);
    if reading.exit_code() != 0 {
        return Err(reading);
    }
    let mut seen_all = Vec::new();
    if let Some(Value::Array(values)) = &reading.value {
        for value in values {
            match seen(value) {
                Ok(seen) => seen_all.push(seen),
                Err(_) => reading.gaps.push(Gap {
                    kind: GapKind::Invalid,
                    scope: "envelope-store".to_string(),
                    message: "an envelope in the store has no readable subject".to_string(),
                }),
            }
        }
    }
    if !reading.gaps.is_empty() {
        reading.state = State::Unknown;
        reading.coverage = Coverage03::Partial;
        return Err(reading);
    }
    Ok(heads_for(&seen_all, subject))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The contract's golden group, pinned verbatim from false-brain
    /// `agent-tooling/contracts/envelope.v1.vectors.json` (2026-12-28): the
    /// domain is the contract's own schema ID, so these vectors check this
    /// implementation against the contract's bytes, not against itself.
    const GOLDEN_DOMAIN: &str = "false-protocol/envelope.v1";

    fn golden_input() -> Value {
        decode(
            br#"{"schema":"false-protocol/envelope.v1","producer":{"domain":"false-systems/sykli","instance":"review-1"},"subject":{"type":"tree","id":"cafe02da4b"},"observed_at":"2026-12-28T12:00:00Z","recorded_at":"2026-12-28T12:00:01Z","payload":{"verdict":"passed"},"coverage":{"state":"complete","gaps":[]}}"#,
        )
        .unwrap()
    }

    #[test]
    fn golden_minimal_envelope() {
        let value = golden_input();
        assert_eq!(
            String::from_utf8(canonical(&value).unwrap()).unwrap(),
            r#"{"coverage":{"gaps":[],"state":"complete"},"observed_at":"2026-12-28T12:00:00Z","payload":{"verdict":"passed"},"producer":{"domain":"false-systems/sykli","instance":"review-1"},"recorded_at":"2026-12-28T12:00:01Z","schema":"false-protocol/envelope.v1","subject":{"id":"cafe02da4b","type":"tree"}}"#
        );
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:bf69914b999ddc8bc8129e7f0d19b364351c368f47b35a99b7638b68600620eb"
        );
    }

    #[test]
    fn golden_subject_type_changes_the_id() {
        let mut value = golden_input();
        value["subject"]["type"] = Value::String("commit".to_owned());
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:eef582e693969329f95fa97f08deb712b9c3ed56b3bcced1749014c803913f71"
        );
    }

    #[test]
    fn golden_non_utf8_payload_as_byte_array() {
        let mut value = golden_input();
        value["payload"] = decode(br#"{"data":[0,255,10]}"#).unwrap();
        assert_eq!(
            String::from_utf8(canonical(&value["payload"]).unwrap()).unwrap(),
            r#"{"data":[0,255,10]}"#
        );
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:148b220e96aba1d9270c603a5e8f67f93713417c0f1d65a014b8aceddd89559a"
        );
    }

    #[test]
    fn golden_id_field_excluded_from_its_own_hash() {
        let mut value = golden_input();
        value["id"] = Value::String(
            "sha256:bf69914b999ddc8bc8129e7f0d19b364351c368f47b35a99b7638b68600620eb".to_owned(),
        );
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:bf69914b999ddc8bc8129e7f0d19b364351c368f47b35a99b7638b68600620eb"
        );
    }

    #[test]
    fn golden_previous_field_inside_hash() {
        let mut value = golden_input();
        value["previous"] = Value::Array(vec![Value::String(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".to_owned(),
        )]);
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:67f90b3925ce2c4f07e16860edbf8a665c373afc7b217bdf7f4d530691d0092d"
        );
    }

    #[test]
    fn golden_coverage_change_changes_the_id() {
        let mut value = golden_input();
        value["coverage"] =
            decode(br#"{"state":"partial","gaps":[{"kind":"unreadable"}]}"#).unwrap();
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:7cbc0362eb637e789ac024ca5c59e392f60cdc241aa98bdc469dba92ed2248a3"
        );
    }

    #[test]
    fn golden_attestation_field_inside_hash() {
        let mut value = golden_input();
        value["attestation"] = decode(br#"{"kind":"person-review","by":"yair"}"#).unwrap();
        assert_eq!(
            identity(GOLDEN_DOMAIN, &value).unwrap(),
            "sha256:3659e74000398fea8736513dddb90feb466413e58e2cdf4fc5b9628cce6ab0c9"
        );
    }

    // ---- the canonicalization group -------------------------------------

    #[test]
    fn key_order_is_sorted_at_every_depth() {
        let value = decode(br#"{"b":1,"a":2,"c":{"z":0,"y":1}}"#).unwrap();
        assert_eq!(
            String::from_utf8(canonical(&value).unwrap()).unwrap(),
            r#"{"a":2,"b":1,"c":{"y":1,"z":0}}"#
        );
    }

    #[test]
    fn duplicate_keys_are_rejected() {
        assert!(decode(br#"{"a":1,"a":2}"#).is_err());
        assert!(decode(br#"{"a":{"x":1,"x":2}}"#).is_err());
        assert!(decode(br#"[{"a":1,"a":2}]"#).is_err());
    }

    #[test]
    fn floating_point_numbers_are_rejected() {
        assert!(decode(br#"{"a":1.5}"#).is_err());
        assert!(decode(br#"{"a":{"b":2.0}}"#).is_err());
        // The producer-side guard binds native values too, which JSON text
        // cannot carry NaN or Infinity as.
        let mut value = golden_input();
        value["payload"] = Value::from(1.5);
        assert!(canonical(&value).is_err());
        assert!(identity(GOLDEN_DOMAIN, &value).is_err());
    }

    /// T-8: a document that is not valid UTF-8 is refused — never repaired
    /// into a lossy U+FFFD string, never silently omitted.
    #[test]
    fn a_document_must_be_valid_utf8() {
        assert!(decode(&[0xFF, 0xFE, 0x00]).is_err());
        // Non-UTF-8 payload bytes travel as an explicit byte array (OQ-5),
        // which round-trips exactly.
        let value = decode(br#"{"data":[0,255,10]}"#).unwrap();
        assert_eq!(
            String::from_utf8(canonical(&value).unwrap()).unwrap(),
            r#"{"data":[0,255,10]}"#
        );
    }

    #[test]
    fn domain_separation() {
        let value = golden_input();
        let one = identity(GOLDEN_DOMAIN, &value).unwrap();
        // The same canonical bytes under another schema never collide.
        assert_ne!(identity(INTENT_SCHEMA, &value).unwrap(), one);
        // The same domain and bytes always agree.
        assert_eq!(identity(GOLDEN_DOMAIN, &value).unwrap(), one);
    }

    // ---- the builders (T-1/T-2, X-6) ------------------------------------

    fn intent() -> Intent<'static> {
        Intent {
            session: "1798217735-2686",
            name_sha256: Some(content_digest(b"vibe")),
            role_sha256: Some(content_digest(b"implementer")),
            intent_sha256: content_digest(b"CL-02-T slice: the raw text never enters"),
            previous: Vec::new(),
            observed_at: "2026-12-29T12:00:00Z",
            recorded_at: "2026-12-29T12:00:01Z",
        }
    }

    #[test]
    fn the_intent_envelope_carries_safe_identifiers_only() {
        let (value, bytes) = intent_envelope(&intent()).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        // X-6: no raw text and no absolute paths in the envelope — the
        // intent text and the name and role travel only as digests (a label
        // is human-typed and can be an absolute path, so it never enters
        // verbatim).
        assert!(!text.contains("CL-02-T slice"), "{text}");
        assert!(!text.contains("the raw text never enters"), "{text}");
        assert!(!text.contains("vibe"), "{text}");
        assert!(!text.contains("implementer"), "{text}");
        assert!(!text.contains("/Users"), "{text}");
        assert_eq!(value["schema"], Value::String(INTENT_SCHEMA.to_owned()));
        assert_eq!(
            value["subject"]["type"],
            Value::String("session".to_owned())
        );
        assert_eq!(
            value["subject"]["id"],
            Value::String("1798217735-2686".to_owned())
        );
        assert_eq!(
            value["payload"]["name_sha256"],
            Value::String(content_digest(b"vibe"))
        );
        assert_eq!(
            value["payload"]["role_sha256"],
            Value::String(content_digest(b"implementer"))
        );
        assert!(
            value["payload"].get("name").is_none(),
            "no verbatim name field"
        );
        assert_eq!(
            value["payload"]["intent_sha256"],
            Value::String(content_digest(b"CL-02-T slice: the raw text never enters"))
        );
        assert!(value.get("previous").is_none(), "no previous when empty");
        // The stored bytes are the canonical form, and the id verifies.
        let id = value["id"].as_str().unwrap().to_owned();
        assert!(valid_id(&id));
        assert_eq!(verify(&bytes, INTENT_SCHEMA).unwrap(), value);
        assert_eq!(identity(INTENT_SCHEMA, &value).unwrap(), id);
    }

    #[test]
    fn the_handover_envelope_carries_digests_not_notes() {
        let note = HandoverNote {
            branch: "cl02-t-observation-intent",
            head: Some("5eecf7bb89fbb69dbf80622a609e6833a26bb457"),
            written_at: 1798217735,
            unfinished_sha256: Some(content_digest(b"the parser's error tests")),
            next_sha256: Some(content_digest(b"run the gate")),
            surprised_sha256: None,
            previous: Vec::new(),
            observed_at: "2026-12-29T12:00:00Z",
            recorded_at: "2026-12-29T12:00:00Z",
        };
        let (value, bytes) = handover_envelope(&note).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        // X-6: the notes themselves never enter the envelope.
        assert!(!text.contains("the parser's error tests"), "{text}");
        assert!(!text.contains("run the gate"), "{text}");
        assert_eq!(value["schema"], Value::String(HANDOVER_SCHEMA.to_owned()));
        assert_eq!(value["subject"]["type"], Value::String("work".to_owned()));
        assert_eq!(
            value["subject"]["id"],
            Value::String("cl02-t-observation-intent".to_owned())
        );
        assert_eq!(
            value["payload"]["head"],
            Value::String("5eecf7bb89fbb69dbf80622a609e6833a26bb457".to_owned())
        );
        assert_eq!(value["payload"]["written_at"], Value::from(1798217735u64));
        assert_eq!(
            value["payload"]["unfinished_sha256"],
            Value::String(content_digest(b"the parser's error tests"))
        );
        assert!(
            value["payload"].get("surprised_sha256").is_none(),
            "an absent note leaves no field"
        );
        let id = value["id"].as_str().unwrap().to_owned();
        assert_eq!(verify(&bytes, HANDOVER_SCHEMA).unwrap(), value);
        assert_eq!(identity(HANDOVER_SCHEMA, &value).unwrap(), id);
    }

    #[test]
    fn previous_sits_inside_the_hashed_bytes() {
        let (first, _) = intent_envelope(&intent()).unwrap();
        let first_id = first["id"].as_str().unwrap().to_owned();
        let mut second_intent = intent();
        second_intent.previous = vec![first_id.clone()];
        let (second, _) = intent_envelope(&second_intent).unwrap();
        let second_id = second["id"].as_str().unwrap().to_owned();
        assert_ne!(first_id, second_id, "previous changes the id (OQ-3)");
        assert_eq!(
            second["previous"],
            Value::Array(vec![Value::String(first_id.clone())])
        );
        // The chain reads back: the second envelope's head is itself, and
        // the first is named in its previous.
        let envelopes = vec![seen(&first).unwrap(), seen(&second).unwrap()];
        let subject = subject_key(&second).unwrap();
        assert_eq!(heads_for(&envelopes, &subject), vec![second_id]);
    }

    #[test]
    fn sibling_heads_are_all_heads() {
        // Two hand-made envelopes of one subject, neither naming the other:
        // a conflict a projector says, never a winner it picks (ARC-005).
        let (a, _) = intent_envelope(&intent()).unwrap();
        let mut other = intent();
        other.recorded_at = "2026-12-29T12:00:02Z";
        let (b, _) = intent_envelope(&other).unwrap();
        let envelopes = vec![seen(&a).unwrap(), seen(&b).unwrap()];
        let subject = subject_key(&a).unwrap();
        let mut heads = heads_for(&envelopes, &subject);
        heads.sort();
        let mut expected = vec![
            a["id"].as_str().unwrap().to_owned(),
            b["id"].as_str().unwrap().to_owned(),
        ];
        expected.sort();
        assert_eq!(heads, expected, "both siblings are preserved as heads");
        // A new envelope links both forward, merging rather than choosing.
        let mut merged_intent = intent();
        merged_intent.previous = heads.clone();
        let (merged, _) = intent_envelope(&merged_intent).unwrap();
        let envelopes = vec![seen(&a).unwrap(), seen(&b).unwrap(), seen(&merged).unwrap()];
        assert_eq!(
            heads_for(&envelopes, &subject),
            vec![merged["id"].as_str().unwrap().to_owned()]
        );
    }

    #[test]
    fn typed_subjects_with_the_same_identifier_are_distinct() {
        let (intent_value, _) = intent_envelope(&intent()).unwrap();
        let note = HandoverNote {
            branch: "1798217735-2686",
            head: None,
            written_at: 1,
            unfinished_sha256: None,
            next_sha256: None,
            surprised_sha256: None,
            previous: Vec::new(),
            observed_at: "2026-12-29T12:00:00Z",
            recorded_at: "2026-12-29T12:00:00Z",
        };
        let (handover_value, _) = handover_envelope(&note).unwrap();
        assert_ne!(
            subject_key(&intent_value).unwrap(),
            subject_key(&handover_value).unwrap(),
            "the same identifier string under two subject types is two subjects"
        );
    }

    // ---- observations (T-2) ----------------------------------------------

    #[test]
    fn observations_are_hashed_into_the_snapshot_and_never_written() {
        let observation = Observation {
            kind: "envelope-read",
            source: INTENT_SCHEMA.to_string(),
            content_sha256: content_digest(b"the bytes read"),
        };
        let snapshot = input_snapshot(std::slice::from_ref(&observation)).unwrap();
        assert_eq!(snapshot.len(), 1);
        assert!(valid_id(&snapshot[0]));
        // Domain-separated: the same bytes under another schema differ.
        let other = identity(INTENT_SCHEMA, &observation_value(&observation)).unwrap();
        assert_ne!(snapshot[0], other);
        // T-2: the store refuses to write an observation.
        let temp = tempfile::tempdir().unwrap();
        let error = write_envelope(
            temp.path(),
            OBSERVATION_SCHEMA,
            &observation_value(&observation),
        )
        .unwrap_err();
        assert!(error.contains("never written"), "{error}");
        assert!(
            !temp.path().join(ENVELOPES_DIR).exists(),
            "nothing was written"
        );
    }

    // ---- the durable store (T-3, X-4, X-5) -------------------------------

    #[test]
    fn the_store_is_content_addressed_under_the_common_dir() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let (value, _) = intent_envelope(&intent()).unwrap();
        let written = write_envelope(common, INTENT_SCHEMA, &value).unwrap();
        assert!(written.written, "the first write creates the file");
        let id = written.id;
        // T-3: the layout is <common>/.toimija/envelopes/<schema>/<id>.json.
        let path = envelope_path(common, INTENT_SCHEMA, &id);
        assert_eq!(
            path,
            common
                .join(ENVELOPES_DIR)
                .join(INTENT_SCHEMA)
                .join(format!("{id}.json"))
        );
        assert!(
            path.is_file(),
            "the envelope was written at its layout path"
        );
        // X-4: never the occurrence store — the path is disjoint from it.
        assert!(!path.starts_with(common.join(".toimija/occurrences")));
        assert!(!path.to_string_lossy().contains("occurrence"));
        // Content-addressed: the same content returns the same id and writes
        // nothing new; the file verifies.
        let again = write_envelope(common, INTENT_SCHEMA, &value).unwrap();
        assert_eq!(again.id, id);
        assert!(!again.written, "an identical file already held the bytes");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(verify(&bytes, INTENT_SCHEMA).unwrap(), value);
        // The reading sees it whole.
        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.state, State::Readable);
        assert_eq!(reading.coverage, Coverage03::Complete);
        assert_eq!(reading.exit_code(), 0);
        assert!(reading.gaps.is_empty());
        assert_eq!(reading.input_snapshot.len(), 1, "one observation hashed in");
        assert!(valid_id(&reading.input_snapshot[0]));
        let Value::Array(envelopes) = reading.value.unwrap() else {
            panic!("the reading holds an array");
        };
        assert_eq!(envelopes.len(), 1);
        assert_eq!(envelopes[0]["id"], Value::String(id));
    }

    #[test]
    fn an_absent_store_and_an_empty_store_are_not_conflated() {
        let temp = tempfile::tempdir().unwrap();
        // Asked, and authoritatively not there: absent, complete.
        let reading = read_store(temp.path(), INTENT_SCHEMA);
        assert_eq!(reading.state, State::Absent);
        assert_eq!(reading.coverage, Coverage03::Complete);
        assert_eq!(reading.exit_code(), 0);
        // There, and authoritatively holding none: empty, complete.
        let dir = temp.path().join(ENVELOPES_DIR).join(INTENT_SCHEMA);
        std::fs::create_dir_all(&dir).unwrap();
        let reading = read_store(temp.path(), INTENT_SCHEMA);
        assert_eq!(reading.state, State::Empty);
        assert_eq!(reading.coverage, Coverage03::Complete);
        assert_eq!(reading.exit_code(), 0);
    }

    #[test]
    fn a_corrupt_or_foreign_envelope_is_a_said_gap_never_silence() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let (value, _) = intent_envelope(&intent()).unwrap();
        let id = write_envelope(common, INTENT_SCHEMA, &value).unwrap().id;
        let dir = common.join(ENVELOPES_DIR).join(INTENT_SCHEMA);
        // A tampered envelope: valid JSON, wrong content identity.
        let mut tampered = value.clone();
        tampered["payload"]["name"] = Value::String("forged".to_owned());
        std::fs::write(
            dir.join(file_name(
                "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            )),
            canonical(&tampered).unwrap(),
        )
        .unwrap();
        // A foreign schema.
        std::fs::write(
            dir.join(file_name("sha256:1111111111111111111111111111111111111111111111111111111111111111")),
            br#"{"id":"sha256:1111111111111111111111111111111111111111111111111111111111111111","schema":"other.v1"}"#,
        )
        .unwrap();
        // Not canonical JSON at all.
        std::fs::write(
            dir.join(file_name(
                "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            )),
            b"not json",
        )
        .unwrap();

        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Partial);
        assert_eq!(reading.state, State::Unknown);
        assert_eq!(reading.exit_code(), 4, "T-9: the reader exits 4");
        assert_eq!(reading.gaps.len(), 3, "{reading:?}");
        assert!(
            reading
                .gaps
                .iter()
                .any(|gap| gap.kind == GapKind::Unsupported),
            "{reading:?}"
        );
        assert!(
            reading
                .gaps
                .iter()
                .filter(|gap| gap.kind == GapKind::Unreadable)
                .count()
                == 2,
            "{reading:?}"
        );
        // The readable portion is retained; the snapshot covers every file
        // read, corrupt ones included.
        let Value::Array(envelopes) = reading.value.unwrap() else {
            panic!("the readable portion is retained");
        };
        assert_eq!(envelopes.len(), 1);
        assert_eq!(envelopes[0]["id"], Value::String(id));
        assert_eq!(reading.input_snapshot.len(), 4);
        // X-6: gap messages carry no paths and no document-derived text.
        for gap in &reading.gaps {
            assert!(!gap.message.contains("/"), "{gap:?}");
            assert!(!gap.message.contains("forged"), "{gap:?}");
            assert!(!gap.message.contains("other.v1"), "{gap:?}");
        }
        // X-5: a writer refuses to link previous from a store it could not
        // read whole.
        let subject = subject_key(&value).unwrap();
        let refused = heads(common, INTENT_SCHEMA, &subject).unwrap_err();
        assert_eq!(refused.exit_code(), 4);
    }

    /// Review finding (look): a predecessor must share the naming envelope's
    /// subject key. A hand-made chain that crosses subjects is malformed —
    /// said as a gap, never reported complete, and it refuses further writes
    /// (X-5: heads fails closed). Mutation evidence: with the subject match
    /// removed from the predecessor check, this test fails — the
    /// cross-subject link reported complete coverage and heads succeeded.
    #[test]
    fn a_predecessor_of_a_different_subject_is_a_broken_chain() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let build = |session: &'static str, previous: Vec<String>| {
            let mut intent = intent();
            intent.session = session;
            intent.previous = previous;
            intent_envelope(&intent).unwrap().0
        };
        // Two subjects, and a hand-made link across them: the second
        // subject's envelope names the first subject's envelope as its
        // predecessor. Both verify and both are correctly named, so only the
        // subject match can catch the crossing.
        let first = build("session-one", Vec::new());
        let first_id = first["id"].as_str().unwrap().to_owned();
        let crossing = build("session-two", vec![first_id]);
        write_envelope(common, INTENT_SCHEMA, &first).unwrap();
        write_envelope(common, INTENT_SCHEMA, &crossing).unwrap();

        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Partial, "{reading:?}");
        assert_eq!(reading.exit_code(), 4, "T-9: the reader exits 4");
        assert!(
            reading.gaps.iter().any(
                |gap| gap.kind == GapKind::Invalid && gap.message.contains("different subject")
            ),
            "{reading:?}"
        );
        // X-5: further writes refuse — no new envelope links from a store
        // that was not read whole.
        assert!(heads(common, INTENT_SCHEMA, "session::session-one").is_err());
        assert!(heads(common, INTENT_SCHEMA, "session::session-two").is_err());

        // Control: the same link within one subject is a healthy chain —
        // complete coverage, one head, writes allowed.
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let first = build("session-one", Vec::new());
        let first_id = first["id"].as_str().unwrap().to_owned();
        let second = build("session-one", vec![first_id]);
        write_envelope(common, INTENT_SCHEMA, &first).unwrap();
        write_envelope(common, INTENT_SCHEMA, &second).unwrap();
        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Complete, "{reading:?}");
        assert_eq!(
            heads(common, INTENT_SCHEMA, "session::session-one").unwrap(),
            vec![second["id"].as_str().unwrap().to_owned()]
        );
    }

    #[test]
    fn a_path_holding_other_bytes_than_its_name_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let (value, _) = intent_envelope(&intent()).unwrap();
        let id = write_envelope(common, INTENT_SCHEMA, &value).unwrap().id;
        let path = envelope_path(common, INTENT_SCHEMA, &id);
        // Hand-make different bytes at the same content-addressed path.
        let mut other = intent();
        other.recorded_at = "2026-12-29T12:00:09Z";
        let (other_value, other_bytes) = intent_envelope(&other).unwrap();
        std::fs::write(&path, other_bytes).unwrap();
        let error = write_envelope(common, INTENT_SCHEMA, &value).unwrap_err();
        assert!(error.contains("content identity"), "{error}");
        // And the store now says the gap, not silence: the one file verifies
        // but is not named by its content identity, so nothing is readable
        // and the coverage is failed — the reader exits 4 (T-9).
        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Failed);
        assert_eq!(reading.state, State::Unknown);
        assert_eq!(reading.exit_code(), 4);
        assert_eq!(reading.gaps.len(), 1);
        assert_eq!(reading.gaps[0].kind, GapKind::Invalid);
        assert!(reading.value.is_none(), "nothing readable is retained");
        let _ = other_value;
    }

    #[test]
    fn an_unknown_schema_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let (value, _) = intent_envelope(&intent()).unwrap();
        assert!(write_envelope(temp.path(), "toimija-unknown.v1", &value).is_err());
        // A value that does not name the schema is refused too.
        assert!(write_envelope(temp.path(), HANDOVER_SCHEMA, &value).is_err());
    }

    #[test]
    fn a_corrupt_envelope_is_refused_at_verify() {
        let (value, bytes) = intent_envelope(&intent()).unwrap();
        // A tampered payload no longer matches its id.
        let mut tampered = value.clone();
        tampered["payload"]["name"] = Value::String("retired".to_owned());
        let tampered = canonical(&tampered).unwrap();
        assert!(verify(&tampered, INTENT_SCHEMA).is_err());
        // Another schema fails closed (X-5).
        assert!(matches!(
            verify(&bytes, HANDOVER_SCHEMA),
            Err(Refused::UnsupportedSchema)
        ));
        // Not an object, no id, a malformed id.
        assert!(verify(br#"[1,2]"#, INTENT_SCHEMA).is_err());
        assert!(verify(br#"{"schema":"toimija-intent.v1"}"#, INTENT_SCHEMA).is_err());
        let mut bad_id = value.clone();
        bad_id["id"] = Value::String("sha256:XYZ".to_owned());
        assert!(verify(&canonical(&bad_id).unwrap(), INTENT_SCHEMA).is_err());
        // Duplicate keys and floats are refused at read time too (T-8).
        assert!(verify(br#"{"a":1,"a":2}"#, INTENT_SCHEMA).is_err());
        assert!(verify(&[0xFF, 0xFE], INTENT_SCHEMA).is_err());
    }

    #[test]
    fn envelope_file_names_are_their_ids() {
        let id = "sha256:bf69914b999ddc8bc8129e7f0d19b364351c368f47b35a99b7638b68600620eb";
        assert_eq!(file_name(id), format!("{id}.json"));
        assert!(valid_id(id));
        assert!(!valid_id("sha256:short"));
        assert!(!valid_id(
            "bf69914b999ddc8bc8129e7f0d19b364351c368f47b35a99b7638b68600620eb"
        ));
        assert!(!valid_id(
            "sha256:BF69914B999DDC8BC8129E7F0D19B364351C368F47B35A99B7638B68600620EB"
        ));
    }

    #[test]
    fn now_is_rfc3339_utc_with_second_precision() {
        let now = now_rfc3339();
        assert_eq!(now.len(), 20, "{now}");
        assert!(now.ends_with('Z'), "{now}");
        assert_eq!(&now[4..5], "-", "{now}");
        assert_eq!(&now[10..11], "T", "{now}");
        // The civil-from-days algorithm agrees with the work module's.
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
    }

    /// Review round 1 (blocking): a verified envelope whose `previous` names
    /// a predecessor the store does not hold is a broken chain — said as a
    /// gap, never reported as complete, and a writer refuses to link from it.
    #[test]
    fn a_dangling_predecessor_is_a_said_gap_not_complete_coverage() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        // A sound first envelope.
        let (first, _) = intent_envelope(&intent()).unwrap();
        let first_id = write_envelope(common, INTENT_SCHEMA, &first).unwrap().id;
        // A hand-made second envelope, self-consistent and correctly named,
        // whose previous names an id the store does not hold.
        let missing = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut linked = intent();
        linked.recorded_at = "2026-12-29T12:00:05Z";
        linked.previous = vec![missing.to_string()];
        let (second, _) = intent_envelope(&linked).unwrap();
        let second_id = write_envelope(common, INTENT_SCHEMA, &second).unwrap().id;
        assert_ne!(first_id, second_id);

        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Partial, "{reading:?}");
        assert_eq!(reading.state, State::Unknown);
        assert_eq!(reading.exit_code(), 4);
        assert!(
            reading.gaps.iter().any(|gap| {
                gap.kind == GapKind::Unreadable
                    && gap.message == "an envelope names a predecessor the store does not hold"
            }),
            "{reading:?}"
        );
        // Both envelopes are readable and retained; the snapshot covers both.
        let Value::Array(envelopes) = reading.value.unwrap() else {
            panic!("the readable portion is retained");
        };
        assert_eq!(envelopes.len(), 2);
        assert_eq!(reading.input_snapshot.len(), 2);
        // A writer refuses to link previous from this store.
        let subject = subject_key(&first).unwrap();
        assert_eq!(
            heads(common, INTENT_SCHEMA, &subject)
                .unwrap_err()
                .exit_code(),
            4
        );
        // With the predecessor present, the same chain reads whole.
        let mut third = intent();
        third.recorded_at = "2026-12-29T12:00:09Z";
        third.previous = vec![first_id];
        let (third_value, _) = intent_envelope(&third).unwrap();
        // Remove the broken envelope, then link the sound one forward.
        std::fs::remove_file(envelope_path(common, INTENT_SCHEMA, &second_id)).unwrap();
        write_envelope(common, INTENT_SCHEMA, &third_value).unwrap();
        let reading = read_store(common, INTENT_SCHEMA);
        assert_eq!(reading.coverage, Coverage03::Complete, "{reading:?}");
        assert!(reading.gaps.is_empty(), "{reading:?}");
    }
}
