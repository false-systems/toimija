//! Emit a `work.started` occurrence when `toimija run` launches an agent,
//! and nothing else.
//!
//! This is the return of `occurrences` under Leon: toimija writes one
//! occurrence when it starts an agent, under the repository's `.toimija/`,
//! local-only — a file, no server, no network, no new route out. It is
//! bounded: the directory holds the newest `BUDGET` occurrences. A failed
//! write never stops the launch.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use false_protocol::occurrence::{Occurrence, Outcome, Severity};

/// How many occurrences to keep before evicting the oldest.
const BUDGET: usize = 200;

/// The proleptic Gregorian date for days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// The current UTC time as an RFC 3339 string, second precision. std only.
fn rfc3339_now() -> Result<String, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    let secs = now.as_secs() as i64;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let tod = secs.rem_euclid(86_400);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    ))
}

/// Build the `work.started` occurrence for one agent launch. The session is
/// the correlation key; the id is the session and program together.
pub(crate) fn work_started(
    session: &str,
    program: &str,
    repository: &str,
) -> Result<Occurrence, String> {
    Occurrence::new("toimija", "work.started")
        .with_id(format!("{session}-{program}"))
        .with_timestamp(rfc3339_now()?)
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

/// Write the occurrence under `dir`, evicting the oldest over the budget.
/// Best-effort: a failed write must never stop a launch.
pub(crate) fn write(dir: &Path, occurrence: &Occurrence) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec(occurrence).map_err(|error| error.to_string())?;
    std::fs::write(dir.join(format!("{}.json", occurrence.id)), bytes)
        .map_err(|error| error.to_string())?;
    prune(dir);
    Ok(())
}

fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    files.sort_by_key(|(modified, _)| *modified);
    for (_, path) in files.iter().take(files.len().saturating_sub(BUDGET)) {
        let _ = std::fs::remove_file(path);
    }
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
