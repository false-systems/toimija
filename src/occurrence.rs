//! Emit a `work.started` occurrence when `toimija run` launches an agent,
//! and nothing else.
//!
//! This is the return of `occurrences` under Leon: toimija writes one
//! occurrence when it starts an agent, under the common git dir, local-only —
//! a file, no server, no network, no new route out. The timestamp and the
//! bounded write come from the protocol.

use false_protocol::occurrence::{Occurrence, Outcome, Severity};

/// Build the `work.started` occurrence for one agent launch. The session is
/// the correlation key; the id is the session and program together.
pub(crate) fn work_started(
    session: &str,
    program: &str,
    repository: &str,
) -> Result<Occurrence, String> {
    Occurrence::new("toimija", "work.started")
        .with_id(format!("{session}-{program}"))
        .with_timestamp(false_protocol::occurrence::timestamp_now())
        .with_schema("sdlc.work.started", "1")
        .severity(Severity::Info)
        .outcome(Outcome::InProgress)
        .with_correlation_key(session)
        .with_data(serde_json::json!({
            "session": session,
            "program": program,
            "repository": repository,
        }))
        .build()
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_its_session_and_program() {
        let occurrence = work_started("sess-1", "claude", "/repo").unwrap();
        assert_eq!(occurrence.source, "toimija");
        assert_eq!(occurrence.occurrence_type.as_str(), "work.started");
        assert_eq!(occurrence.id, "sess-1-claude");
        assert_eq!(occurrence.correlation_keys, vec!["sess-1"]);
        assert_eq!(occurrence.outcome, Some(Outcome::InProgress));
        assert_eq!(occurrence.schema_id, "sdlc.work.started");
    }
}
