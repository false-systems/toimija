//! Emit a `work.started` occurrence when `toimija run` launches an agent,
//! and nothing else.
//!
//! This is the return of `occurrences` under Leon: toimija writes one
//! occurrence when it starts an agent, under the common git dir, local-only —
//! a file, no server, no network, no new route out.

mod protocol;
mod sdlc;
#[cfg(test)]
#[rustfmt::skip]
#[path = "../vendor/sdlc.v1/vectors.rs"]
mod vectors;
pub(crate) mod store;

fn product() -> protocol::Product {
    protocol::Product::new("toimija").expect("fixed product name")
}

fn authority() -> [protocol::Relation; 1] {
    ["bound_to"].map(|r| protocol::Relation::new("sdlc.v1", r).expect("fixed relation"))
}

use protocol::{Occurrence, Outcome, Severity};

/// One agent per session. Never use an executable path as a storage key.
pub(crate) fn start_id(session: &str) -> String {
    format!("work-{session}")
}

/// Build the start event only once the agent has actually launched.
pub(crate) fn work_started(session: &str, program: &str) -> Occurrence {
    let mut event = Occurrence::raw(
        "toimija",
        "work.started",
        &start_id(session),
        Severity::Info,
        Outcome::InProgress,
        serde_json::json!({
            "session": session,
            "program": std::path::Path::new(program).file_name().and_then(|name| name.to_str()),
        }),
    );
    event.correlation_keys.push(session.into());
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_its_session_and_program_without_private_paths() {
        let occurrence = work_started("sess-1", "/private/repo/claude");
        assert_eq!(occurrence.source, "toimija");
        assert_eq!(occurrence.occurrence_type.as_str(), "work.started");
        assert_eq!(occurrence.id, "work-sess-1");
        assert_eq!(occurrence.correlation_keys, vec!["sess-1"]);
        assert_eq!(occurrence.outcome, Some(Outcome::InProgress));
        assert_eq!(occurrence.schema_id, "sdlc.work.started");
        assert_eq!(
            occurrence.data,
            serde_json::json!({"session": "sess-1", "program": "claude"})
        );
        assert!(!occurrence.data.to_string().contains("/private"));
    }

    #[test]
    fn work_started_matches_the_canonical_payload() {
        let occurrence = work_started("100-42", "claude");
        assert_eq!(
            occurrence.data,
            vectors::valid_payload("work.started").unwrap()
        );
        vectors::check_payload("work.started", &occurrence.data).unwrap();
    }
}
