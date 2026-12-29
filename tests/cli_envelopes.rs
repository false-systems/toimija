use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};

mod common;
use common::{git_available, run_git};

// CL-02-T T-1/T-2/T-3 (ratified 2026-12-28): the durable intent and
// handover envelopes — CL-01 canonical form, content-addressed at
// <common>/.toimija/envelopes/<schema>/<id>.json, safe identifiers only
// (X-6: the texts travel as digests) — ride the default-off env shadow
// TOIMIJA_ENVELOPES_V1=1 (X-2: no producer switch in CL-02). These tests
// drive the real binary against repositories and markers on disk.

fn init_git_repo(path: &Path) {
    run_git(path, &["init", "-b", "main"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
    fs::write(path.join("README.md"), "# Demo\n").unwrap();
    run_git(path, &["add", "README.md"]);
    run_git(path, &["commit", "-m", "initial"]);
}

fn write_marker(root: &Path, id: &str) {
    let dir = root.join(".toimija/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("session.json"),
        format!(
            r#"{{
                "id": "{id}", "pid": 1, "agent": ["claude"],
                "worktree": "/repo", "branch": "main", "head": null,
                "intent": null, "scope": ["src/a.rs"],
                "started_at": 100
            }}"#
        ),
    )
    .unwrap();
}

fn marker_intent(root: &Path, id: &str) -> serde_json::Value {
    let raw =
        fs::read_to_string(root.join(".toimija/sessions").join(id).join("session.json")).unwrap();
    serde_json::from_str::<serde_json::Value>(&raw).unwrap()["intent"].clone()
}

/// The clone's envelope store for a schema (the common git dir of a plain
/// repository is its `.git`).
fn envelopes_dir(repo: &Path, schema: &str) -> PathBuf {
    repo.join(".git")
        .join(".toimija")
        .join("envelopes")
        .join(schema)
}

fn envelope_files(repo: &Path, schema: &str) -> Vec<PathBuf> {
    let dir = envelopes_dir(repo, schema);
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn read_envelope(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// The `sha256:<hex>` content digest of `text`, as the envelopes carry it.
fn digest(text: &str) -> String {
    use sha2::Digest;
    format!("sha256:{:x}", sha2::Sha256::digest(text.as_bytes()))
}

fn intent_command(repo: &Path, text: &str, shadow: bool) -> Command {
    let mut command = common::toimija_command();
    command
        .current_dir(repo)
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", repo.join("test-state"))
        .env("TOIMIJA_SESSION", "100-1")
        .args(["intent", text]);
    if shadow {
        command.env("TOIMIJA_ENVELOPES_V1", "1");
    }
    command
}

/// T-2/T-3/X-2/X-6: the intent envelope is written only under the shadow,
/// at the ratified layout, named by its content identity, carrying the
/// intent as a digest — never raw text — and linking the previous head
/// forward (OQ-3).
#[test]
fn the_intent_envelope_rides_the_default_off_shadow() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");

    // Default off: the marker is written, no envelope store appears.
    intent_command(temp.path(), "closing tracker issues", false)
        .assert()
        .success();
    assert_eq!(
        marker_intent(temp.path(), "100-1"),
        "closing tracker issues"
    );
    assert!(
        !envelopes_dir(temp.path(), "toimija-intent.v1").exists(),
        "no envelope store without the shadow"
    );

    // Shadow on: the durable envelope is written at the T-3 layout.
    intent_command(temp.path(), "closing tracker issues", true)
        .assert()
        .success();
    let files = envelope_files(temp.path(), "toimija-intent.v1");
    assert_eq!(files.len(), 1, "{files:?}");
    let value = read_envelope(&files[0]);
    assert_eq!(value["schema"], "toimija-intent.v1");
    assert_eq!(value["subject"]["type"], "session");
    assert_eq!(value["subject"]["id"], "100-1");
    assert_eq!(value["producer"]["domain"], "false-systems/toimija");
    // X-6: the intent text travels as its digest, never raw.
    let raw = fs::read_to_string(&files[0]).unwrap();
    assert!(!raw.contains("closing tracker issues"), "{raw}");
    assert!(!raw.contains("/Users"), "{raw}");
    assert_eq!(
        value["payload"]["intent_sha256"],
        digest("closing tracker issues")
    );
    // Content-addressed: the file is named by its id.
    let id = value["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("sha256:") && id.len() == 71, "{id}");
    assert_eq!(
        files[0].file_name().unwrap().to_string_lossy(),
        format!("{id}.json")
    );

    // A different declaration links the first head forward (OQ-3).
    intent_command(temp.path(), "something else entirely", true)
        .assert()
        .success();
    let files = envelope_files(temp.path(), "toimija-intent.v1");
    assert_eq!(files.len(), 2, "{files:?}");
    let second = files
        .iter()
        .map(|path| read_envelope(path))
        .find(|value| value["payload"]["intent_sha256"] == digest("something else entirely"))
        .expect("the second envelope");
    assert_eq!(
        second["previous"],
        serde_json::json!([id]),
        "the new envelope links the previous head forward"
    );
}

/// T-2/T-3/X-6: the handover envelope, written before the handover file
/// under the shadow, carrying the notes as digests only.
#[test]
fn the_handover_envelope_rides_the_default_off_shadow() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let handover = |shadow: bool| {
        let mut command = common::toimija_command();
        command.current_dir(temp.path()).args([
            "handover",
            "--unfinished",
            "the parser tests",
            "--next",
            "run the gate",
        ]);
        if shadow {
            command.env("TOIMIJA_ENVELOPES_V1", "1");
        }
        command.assert()
    };
    let handover_file = temp.path().join(".git/.toimija/handovers/main.json");

    // Default off: the handover file is written, no envelope store appears.
    handover(false).success();
    assert!(handover_file.is_file());
    assert!(!envelopes_dir(temp.path(), "toimija-handover.v1").exists());

    // Shadow on: the envelope is written at the T-3 layout, digests only.
    handover(true).success();
    let files = envelope_files(temp.path(), "toimija-handover.v1");
    assert_eq!(files.len(), 1, "{files:?}");
    let value = read_envelope(&files[0]);
    assert_eq!(value["schema"], "toimija-handover.v1");
    assert_eq!(value["subject"]["type"], "work");
    assert_eq!(value["subject"]["id"], "main");
    let raw = fs::read_to_string(&files[0]).unwrap();
    assert!(!raw.contains("the parser tests"), "{raw}");
    assert!(!raw.contains("run the gate"), "{raw}");
    assert_eq!(
        value["payload"]["unfinished_sha256"],
        digest("the parser tests")
    );
    assert_eq!(value["payload"]["next_sha256"], digest("run the gate"));
    assert!(
        value["payload"].get("surprised_sha256").is_none(),
        "an absent note leaves no field"
    );
    assert_eq!(
        value["payload"]["head"].as_str().unwrap().len(),
        40,
        "HEAD's oid is recorded"
    );
    let id = value["id"].as_str().unwrap();
    assert_eq!(
        files[0].file_name().unwrap().to_string_lossy(),
        format!("{id}.json")
    );
}

/// T-9/X-5/X-7: a store that cannot be read whole refuses the shadow write
/// — said on stderr, the reading's exit 4, and no envelope written. The
/// primary artifact stands: the declaration (marker) and the handover file
/// are written first, and the shadow's refusal comes after them, so a
/// corrupt store never costs the user their primary write.
#[test]
fn a_partial_store_refuses_the_shadow_write_and_exits_4() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");
    let corrupt = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

    // A corrupt envelope in the intent store.
    let dir = envelopes_dir(temp.path(), "toimija-intent.v1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{corrupt}.json")), "not json").unwrap();
    intent_command(temp.path(), "why", true)
        .assert()
        .code(4)
        .stderr(predicate::str::contains("intent envelope not written"));
    // The declaration itself stands (the marker is the primary artifact);
    // no envelope was written.
    assert_eq!(marker_intent(temp.path(), "100-1"), "why");
    assert_eq!(envelope_files(temp.path(), "toimija-intent.v1").len(), 1);

    // A corrupt envelope in the handover store: the handover file is written
    // first and stands; the shadow refuses after it, said, exit 4, and no
    // envelope is added.
    let dir = envelopes_dir(temp.path(), "toimija-handover.v1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{corrupt}.json")), "not json").unwrap();
    common::toimija_command()
        .current_dir(temp.path())
        .env("TOIMIJA_ENVELOPES_V1", "1")
        .args(["handover", "--next", "run the gate"])
        .assert()
        .code(4)
        .stderr(predicate::str::contains("handover envelope not written"));
    assert!(
        temp.path()
            .join(".git/.toimija/handovers/main.json")
            .is_file(),
        "the primary write stands; the shadow's refusal comes after it"
    );
    assert_eq!(envelope_files(temp.path(), "toimija-handover.v1").len(), 1);
}

/// Review finding (look): the retention steps belong to the primary
/// declaration, which already stands — a failed shadow write must not skip
/// `--remember-intent` or the machine-wide title retention. The marker is
/// written first, retention runs with it, and only then does the shadow
/// envelope step run; its refusal (exit 4) comes after all of them.
#[test]
fn a_failed_shadow_write_does_not_skip_title_retention() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");
    let state = tempfile::tempdir().unwrap();
    let corrupt = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    let dir = envelopes_dir(temp.path(), "toimija-intent.v1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{corrupt}.json")), "not json").unwrap();

    let intent = |work: &str, remember: bool| {
        let mut command = common::toimija_command();
        command
            .current_dir(temp.path())
            .env("TOIMIJA_STATE_DIR", state.path())
            .env("TOIMIJA_SESSION", "100-1")
            .env("TOIMIJA_WORK_ID", work)
            .env("TOIMIJA_ENVELOPES_V1", "1")
            .args(["intent", "why"]);
        if remember {
            command.arg("--remember-intent");
        }
        command.assert()
    };
    let title = |work: &str| state.path().join(".toimija/work").join(work);

    // `--remember-intent`: the shadow refuses (corrupt store, exit 4) after
    // the declaration stands — and the title is still saved.
    let work_a = "wid.0123456789abcdef0123456789abcdef";
    intent(work_a, true)
        .code(4)
        .stderr(predicate::str::contains("intent envelope not written"));
    assert_eq!(marker_intent(temp.path(), "100-1"), "why");
    assert_eq!(fs::read_to_string(title(work_a)).unwrap(), "why");

    // The machine-wide retention (a remember-intent file in the state dir)
    // is kept the same way, without the flag.
    fs::create_dir_all(state.path().join(".toimija")).unwrap();
    fs::write(state.path().join(".toimija/remember-intent"), "").unwrap();
    let work_b = "wid.fedcba9876543210fedcba9876543210";
    intent(work_b, false)
        .code(4)
        .stderr(predicate::str::contains("intent envelope not written"));
    assert_eq!(fs::read_to_string(title(work_b)).unwrap(), "why");
}

/// Review round 2 (look): the CLI must pass digests, not raw labels, into
/// the envelope's digest fields — a unit test that precomputes digests
/// cannot catch the wiring passing a raw name through. Declare a name and
/// role under the shadow and read the envelope back.
#[test]
fn the_shadow_passes_name_and_role_as_digests_not_raw_text() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");

    common::toimija_command()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env("TOIMIJA_SESSION", "100-1")
        .env("TOIMIJA_ENVELOPES_V1", "1")
        .args([
            "intent",
            "closing tracker issues",
            "--name",
            "salmon",
            "--role",
            "reviewer",
        ])
        .assert()
        .success();

    let files = envelope_files(temp.path(), "toimija-intent.v1");
    assert_eq!(files.len(), 1, "{files:?}");
    let raw = fs::read_to_string(&files[0]).unwrap();
    let value = read_envelope(&files[0]);
    // The labels travel as digests; the raw words appear nowhere.
    assert!(!raw.contains("salmon"), "{raw}");
    assert!(!raw.contains("reviewer"), "{raw}");
    assert_eq!(value["payload"]["name_sha256"], digest("salmon"));
    assert_eq!(value["payload"]["role_sha256"], digest("reviewer"));
    assert!(value["payload"].get("name").is_none(), "{value}");
    assert!(value["payload"].get("role").is_none(), "{value}");
}

/// T-3: the durable layout lives in the clone's common git dir; outside any
/// repository there is none, and the shadow says so before anything is
/// written — while the default path is unchanged.
#[test]
fn the_shadow_says_no_envelope_outside_a_repository() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    write_marker(state.path(), "100-1");
    let intent = |shadow: bool| {
        let mut command = common::toimija_command();
        command
            .current_dir(temp.path())
            .env_remove("TOIMIJA_WORK_ID")
            .env("TOIMIJA_STATE_DIR", state.path())
            .env("TOIMIJA_SESSION", "100-1")
            .args(["intent", "why"]);
        if shadow {
            command.env("TOIMIJA_ENVELOPES_V1", "1");
        }
        command.assert()
    };

    // Shadow on, outside any repository: refused, said, nothing written.
    intent(true)
        .failure()
        .stderr(predicate::str::contains("no common git dir"));
    assert!(marker_intent(state.path(), "100-1").is_null());

    // Default off: the declaration works as today.
    intent(false).success();
    assert_eq!(marker_intent(state.path(), "100-1"), "why");
}
