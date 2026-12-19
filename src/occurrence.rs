//! Emit a `work.started` occurrence when `toimija run` launches an agent,
//! and nothing else.
//!
//! This is the return of `occurrences` under Leon: toimija writes one
//! occurrence when it starts an agent, under the common git dir, local-only —
//! a file, no server, no network, no new route out. The timestamp and the
//! bounded write come from the protocol.

pub(crate) mod store;

use false_protocol::occurrence::{Occurrence, Outcome, Severity};

/// One agent per session. Never use an executable path as a storage key.
pub(crate) fn start_id(session: &str) -> String {
    format!("work-{session}")
}

/// Build the start event only once the agent has actually launched.
pub(crate) fn work_started(
    session: &str,
    program: &str,
    repository: &str,
) -> Result<Occurrence, String> {
    Occurrence::new("toimija", "work.started")
        .with_id(start_id(session))
        .with_timestamp(false_protocol::occurrence::timestamp_now())
        .with_schema("sdlc.work.started", "1")
        .severity(Severity::Info)
        .outcome(Outcome::InProgress)
        .with_correlation_key(session)
        .with_data(serde_json::json!({
            "session": session,
            "program": std::path::Path::new(program).file_name().and_then(|name| name.to_str()),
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
        assert_eq!(occurrence.id, "work-sess-1");
        assert_eq!(occurrence.correlation_keys, vec!["sess-1"]);
        assert_eq!(occurrence.outcome, Some(Outcome::InProgress));
        assert_eq!(occurrence.schema_id, "sdlc.work.started");
    }
}
