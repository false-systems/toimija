//! Session markers for `toimija run`.
//!
//! Each `run` session owns `.toimija/sessions/<id>/session.json`: who the
//! agent is, where it works, and why it says it is there. The marker lives
//! exactly as long as its `run`: written when the session opens, stamped once
//! a minute while the agent runs, and removed when the agent exits. No daemon,
//! no network, no git process: plain files, written by the command that owns
//! them.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Directory, relative to the repo root, holding all per-session state.
pub const SESSIONS_SUBDIR: &str = ".toimija/sessions";

/// Handshake variables that only mean something inside a repository. A
/// session outside one clears them for the child, so a value inherited from
/// an outer session cannot point it at another session's repository.
pub const REPO_ONLY_ENV: &[&str] = &["TOIMIJA_REPO_ROOT", "TOIMIJA_WORK_STARTED_ID"];

/// Overrides where sessions opened outside any Git repository live.
pub const STATE_DIR_ENV: &str = "TOIMIJA_STATE_DIR";

fn valid_work_id(id: &str) -> bool {
    id.strip_prefix("wid.").is_some_and(|s| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub(crate) fn parse_work_id(raw: &str) -> std::result::Result<String, String> {
    valid_work_id(raw)
        .then(|| raw.to_owned())
        .ok_or_else(|| "expected wid. followed by 32 lowercase hex digits".into())
}

pub(crate) fn inherited_work() -> Option<String> {
    std::env::var("TOIMIJA_WORK_ID")
        .ok()
        .filter(|id| valid_work_id(id))
}

pub(crate) fn work_id(explicit: Option<&str>) -> String {
    use std::hash::{BuildHasher, RandomState};
    if let Some(id) = explicit.map(str::to_owned).or_else(inherited_work) {
        return id;
    }
    // Randomised across processes and machines, not a credential.
    let random = RandomState::new();
    let stamp = (std::time::SystemTime::now(), std::process::id());
    format!(
        "wid.{:016x}{:016x}",
        random.hash_one((stamp, 0)),
        random.hash_one((stamp, 1))
    )
}

/// Machine preference; never read it from the checkout.
pub(crate) fn keep_titles() -> bool {
    if std::env::var_os(STATE_DIR_ENV).is_some_and(|s| s.is_empty()) {
        return false;
    }
    outside_root().is_some_and(|root| {
        let dir = root.join(".toimija");
        fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir())
            && fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
            && fs::symlink_metadata(dir.join("remember-intent")).is_ok_and(|m| m.is_file())
    })
}

/// Only persist a deliberate short label, never task text or the launch packet.
/// First writer wins: a nested session cannot rename the whole thread.
pub(crate) fn remember(work: &str, title: &str) -> Result<()> {
    use std::io::Write;
    if std::env::var_os(STATE_DIR_ENV).is_some_and(|s| s.is_empty()) {
        anyhow::bail!("state directory not available for work titles");
    }
    let title = title.trim();
    if !valid_work_id(work)
        || title.is_empty()
        || title.chars().count() > 160
        || title
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        anyhow::bail!("expected a work ID and a single-line intent of at most 160 characters");
    }
    let root = outside_root().context("missing local state directory")?;
    std::fs::create_dir_all(&root)?;
    if !std::fs::symlink_metadata(&root)?.is_dir() {
        anyhow::bail!("expected a real state directory");
    }
    let dir = root.join(".toimija/work");
    crate::owned::ensure_dir(&root, &dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let path = dir.join(work);
    let temp = dir.join(format!(".{work}.{}", std::process::id()));
    let mut file = crate::owned::open_nofollow(&temp, &mut options)?;
    let publish = || -> std::io::Result<()> {
        file.write_all(title.as_bytes())?;
        file.sync_all()?;
        drop(file);
        // Link rather than rename: concurrent continuations cannot overwrite.
        match fs::hard_link(&temp, &path) {
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) =>
            {
                Ok(())
            }
            result => result,
        }
    };
    let result = publish();
    fs::remove_file(temp)?;
    Ok(result?)
}

/// Where sessions opened outside any Git repository live:
/// machine-local state, never a `.toimija/` folder in the directory the agent
/// works in. `$TOIMIJA_STATE_DIR`, else `$XDG_STATE_HOME/toimija`, else
/// `$HOME/.local/state/toimija`; only absolute paths count. `None` when none
/// resolves. Sessions sit under `<root>/.toimija/sessions/` like a repo's, so
/// every write still goes through the one `.toimija/` guard.
pub fn outside_root() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute(STATE_DIR_ENV)
        .or_else(|| absolute("XDG_STATE_HOME").map(|path| path.join("toimija")))
        .or_else(|| absolute("HOME").map(|path| path.join(".local/state/toimija")))
}

/// Whether `root` holds a marker for session `id`. The id is checked for the
/// `<unix-secs>-<pid>` shape first, so it can never name a path.
pub fn marker_exists(root: &Path, id: &str) -> bool {
    is_valid_session_id(id)
        && root
            .join(SESSIONS_SUBDIR)
            .join(id)
            .join("session.json")
            .is_file()
}

/// On-disk session marker (`session.json`). Self-describing, so `toimija
/// sessions` needs nothing else to list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarker {
    pub id: String,
    pub pid: u32,
    /// When `pid` started, as the operating system records it: an opaque
    /// token, compared only for equality with what the same machine reads for
    /// that pid later (`crate::sessions::process_start`). A pid outlives its
    /// process; a live pid that started at another time is another process.
    /// `None` where the start cannot be read: the pid alone decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_start: Option<u64>,
    pub agent: Vec<String>,
    /// Absolute path of the folder the agent works in: a worktree, or a
    /// folder outside any repository. Distinguishes sessions that share a
    /// repository but check out separate worktrees.
    #[serde(default)]
    pub worktree: String,
    pub branch: Option<String>,
    /// HEAD when the session started. It stays fixed so a later packet can
    /// report drift.
    #[serde(default)]
    pub head: Option<String>,
    /// Free-text declaration of *why* the session is here. `None` renders as
    /// `unknown`. Advisory, not an assignment.
    #[serde(default)]
    pub intent: Option<String>,
    /// What the session calls itself, as it declared: one short line
    /// ([`label`]). Absent when it never said. Advisory, like `intent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The part the session says it plays (`reviewer`, `tester`): one short
    /// line ([`label`]), its own words. Absent when it never said. Never an
    /// assignment, and nothing here checks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Zero or more declared paths the session expects to touch. Advisory
    /// only: never a lock, never ownership. Empty renders as `unknown`.
    #[serde(default)]
    pub scope: Vec<String>,
    pub started_at: u64,
    /// Unix seconds when `run` last stamped the marker: once a minute while
    /// its agent runs, and whenever the session declares its intent. `None`
    /// falls back to `started_at`.
    #[serde(default)]
    pub last_seen_at: Option<u64>,
    /// What `run` had for the agent but could not put in its context, because
    /// it has no delivery for that agent: `alert`, `packet`, `task`,
    /// `briefing`. Empty when everything was delivered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undelivered: Vec<String>,
}

/// Compose a session id as `<unix-secs>-<pid>`. Roughly sortable by
/// start time; the pid disambiguates sessions opened in the same second. Pure, so
/// tests are deterministic.
pub fn session_id(started_at: u64, pid: u32) -> String {
    format!("{started_at}-{pid}")
}

/// An open `run` session: its directory and marker.
pub struct Session {
    pub id: String,
    root: PathBuf,
    pub dir: PathBuf,
    marker_path: PathBuf,
    marker: SessionMarker,
}

impl Session {
    /// Open a new session under `repo_root` for the wrapped `agent` argv,
    /// carrying the optional `intent` and declared `scope`: create the
    /// session directory and write the marker.
    pub fn open(
        repo_root: &Path,
        agent: &[String],
        intent: Option<String>,
        scope: Vec<String>,
    ) -> Result<Session> {
        Self::open_at(repo_root, repo_root, agent, intent, scope)
    }

    /// Open a session for an agent working in `folder`, which is not inside
    /// any Git repository. The session lives under `state_root`
    /// (see [`outside_root`]) and records `folder` as its worktree.
    pub fn open_outside(
        state_root: &Path,
        folder: &Path,
        agent: &[String],
        intent: Option<String>,
        scope: Vec<String>,
    ) -> Result<Session> {
        fs::create_dir_all(state_root).with_context(|| {
            format!(
                "failed to create the state directory {}",
                state_root.display()
            )
        })?;
        Self::open_at(state_root, folder, agent, intent, scope)
    }

    /// Open a session under `root` whose agent works in `worktree`.
    fn open_at(
        root: &Path,
        worktree: &Path,
        agent: &[String],
        intent: Option<String>,
        scope: Vec<String>,
    ) -> Result<Session> {
        let started_at = now_secs();
        let pid = std::process::id();
        let id = session_id(started_at, pid);
        let dir = root.join(SESSIONS_SUBDIR).join(&id);
        crate::owned::ensure_dir(root, &dir).context("failed to open the session")?;
        let marker = SessionMarker {
            id: id.clone(),
            pid,
            pid_start: crate::sessions::process_start(pid),
            agent: agent.to_vec(),
            worktree: worktree.display().to_string(),
            branch: None,
            head: None,
            intent,
            name: None,
            role: None,
            scope,
            started_at,
            last_seen_at: Some(started_at),
            undelivered: Vec::new(),
        };
        let session = Session {
            id,
            root: root.to_path_buf(),
            marker_path: dir.join("session.json"),
            dir,
            marker,
        };
        session.write_marker()?;
        Ok(session)
    }

    /// The marker as this session wrote it last.
    pub fn marker(&self) -> &SessionMarker {
        &self.marker
    }

    /// Record the entry branch and HEAD, and rewrite the marker.
    pub fn record_git(&mut self, branch: Option<String>, head: Option<String>) -> Result<()> {
        self.marker.branch = branch;
        self.marker.head = head;
        self.write_marker()
    }

    /// Record the name and role the session declared at launch.
    pub fn record_identity(&mut self, name: Option<String>, role: Option<String>) -> Result<()> {
        self.marker.name = name;
        self.marker.role = role;
        self.write_marker()
    }

    /// Record what the agent was not handed (see [`SessionMarker::undelivered`]).
    pub fn record_undelivered(&mut self, items: Vec<String>) -> Result<()> {
        self.marker.undelivered = items;
        self.write_marker()
    }

    /// End the session: remove its directory and the marker in it, so no
    /// reader takes an ended session for a working one. Returns the marker as
    /// it stood on disk last, with what the agent declared while it ran
    /// (`toimija intent`), or as this session wrote it when that cannot be
    /// read back.
    pub fn end(self) -> Result<SessionMarker> {
        let last = load_marker(&self.dir)
            .ok()
            .filter(|on_disk| on_disk.id == self.id)
            .unwrap_or(self.marker);
        crate::owned::remove_dir(&self.root, &self.dir).context("failed to end the session")?;
        Ok(last)
    }

    /// The handshake the wrapped child inherits: who the session is, and the
    /// repository it runs in.
    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("TOIMIJA_RUN", OsString::from("1")),
            ("TOIMIJA_SESSION", OsString::from(&self.id)),
            ("TOIMIJA_RUN_ID", OsString::from(&self.id)),
            ("TOIMIJA_REPO_ROOT", self.root.as_os_str().to_os_string()),
            (
                "TOIMIJA_WORK_STARTED_ID",
                crate::occurrence::start_id(&self.id).into(),
            ),
        ]
    }

    /// The handshake for a session outside any repository: who it is, and
    /// where its marker lives. Pair with clearing [`REPO_ONLY_ENV`].
    pub fn env_outside(&self) -> Vec<(&'static str, OsString)> {
        vec![
            (STATE_DIR_ENV, self.root.clone().into_os_string()),
            ("TOIMIJA_RUN", OsString::from("1")),
            ("TOIMIJA_SESSION", OsString::from(&self.id)),
            ("TOIMIJA_RUN_ID", OsString::from(&self.id)),
        ]
    }

    fn write_marker(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(&self.marker)?;
        crate::owned::replace(
            &self.root,
            &self.marker_path,
            format!("{json}\n").as_bytes(),
        )
    }
}

/// The `run` session this process was launched under, if any: a valid
/// `TOIMIJA_SESSION` id whose marker exists under *this* repo root and whose
/// process is not provably gone. Resolution is per-repo — an id inherited
/// from a session in another repo finds no marker here and resolves to
/// `None`, so a handshake can never steer writes into the wrong repo. Returns
/// the id and the session directory.
///
/// Unreadable ≠ missing: a marker that exists but cannot be read or parsed —
/// or whose recorded id disagrees with its directory — still resolves to
/// `None`, but it is warned about. Only a missing marker stays quiet.
pub fn ambient_session(repo_root: &Path) -> Option<(String, PathBuf)> {
    // Empty reads as unset: `run` clears handshake values that way for Codex.
    let id = std::env::var("TOIMIJA_SESSION").ok()?;
    if !is_valid_session_id(&id) {
        return None;
    }
    let dir = repo_root.join(SESSIONS_SUBDIR).join(&id);
    let marker_path = dir.join("session.json");
    let unreadable = |error: &dyn std::fmt::Display| {
        warn!(
            event = "toimija.session.marker_unreadable",
            path = %marker_path.display(),
            error = %error
        );
    };
    let raw = match fs::read_to_string(&marker_path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            unreadable(&error);
            return None;
        }
    };
    let marker: SessionMarker = match serde_json::from_str(&raw) {
        Ok(marker) => marker,
        Err(error) => {
            unreadable(&error);
            return None;
        }
    };
    if marker.id != id {
        warn!(
            event = "toimija.session.marker_mismatch",
            path = %marker_path.display(),
            expected = %id,
            found = %marker.id
        );
        return None;
    }
    // A `run` killed before it could remove its marker (SIGKILL, OOM) leaves
    // the agent running with the handshake. That session is over.
    if crate::sessions::process_gone(repo_root, &marker) {
        warn!(
            event = "toimija.session.process_gone",
            session = %id,
            pid = marker.pid
        );
        return None;
    }
    Some((id, dir))
}

/// Read the marker in a session directory.
pub fn load_marker(session_dir: &Path) -> Result<SessionMarker> {
    let marker_path = session_dir.join("session.json");
    let raw = fs::read_to_string(&marker_path)
        .with_context(|| format!("failed to read {}", marker_path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("failed to parse {}", marker_path.display()))
}

/// The heartbeat: stamp `last_seen_at = now` on the marker of session `id`.
/// `run` calls it once a minute while its agent runs; it is a file write and
/// starts no process. A missing marker is left alone. An unreadable or
/// corrupt marker is an error — silence here means heartbeats stop stamping
/// and a live session gets misreported stale.
pub fn touch(root: &Path, id: &str) -> Result<()> {
    let marker_path = root.join(SESSIONS_SUBDIR).join(id).join("session.json");
    let raw = match fs::read_to_string(&marker_path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", marker_path.display()));
        }
    };
    let mut marker: SessionMarker = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", marker_path.display()))?;
    // WP-08B TOI-001 (ratified 2026-12-27): a marker whose id disagrees with
    // its directory is not stamped — the heartbeat refuses to keep a
    // mismatched identity live.
    anyhow::ensure!(
        marker.id == id,
        "session marker at {} records id {} but its directory is {id}; refusing to stamp a mismatched marker",
        marker_path.display(),
        marker.id
    );
    marker.last_seen_at = Some(now_secs());
    let json = serde_json::to_string_pretty(&marker)?;
    crate::owned::replace(root, &marker_path, format!("{json}\n").as_bytes())
}

/// Whether `id` has the `<unix-secs>-<pid>` shape `run` mints.
/// `toimija intent` reads the id from the environment, so this is also the
/// guard that keeps a hostile `TOIMIJA_SESSION` from steering the marker path
/// out of `.toimija/sessions/`.
pub fn is_valid_session_id(id: &str) -> bool {
    match id.split_once('-') {
        Some((secs, pid)) => {
            !secs.is_empty()
                && !pid.is_empty()
                && secs.bytes().all(|byte| byte.is_ascii_digit())
                && pid.bytes().all(|byte| byte.is_ascii_digit())
        }
        None => false,
    }
}

/// The longest name or role a session may declare, in characters.
pub const LABEL_MAX_CHARS: usize = 40;

/// A declared name or role: trimmed, and one line of at most
/// [`LABEL_MAX_CHARS`] characters with no control character and no Unicode
/// line or paragraph separator, so it cannot
/// forge a line of a listing or carry a terminal escape into one.
pub fn label(raw: &str) -> std::result::Result<String, String> {
    let value = raw.trim();
    if value.is_empty()
        || value.chars().count() > LABEL_MAX_CHARS
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(format!(
            "must be one line of at most {LABEL_MAX_CHARS} characters, not blank"
        ));
    }
    Ok(value.to_string())
}

/// The longest intent a session may declare, in bytes (CL-02-T T-7,
/// proposed default ratified 2026-12-28: today the intent is unbounded
/// free text). **The owner pins the exact limit before this lands.**
pub const INTENT_MAX_BYTES: usize = 4096;

/// A declared intent (T-7): at most [`INTENT_MAX_BYTES`] bytes. Multiline
/// is allowed — unlike a [`label`], an intent may span lines; the marker
/// keeps the text whole and every reading escapes it
/// ([`crate::path_codec::escape_text`]), so a newline never forges a line
/// of a listing or emits a raw terminal escape.
pub fn intent_text(raw: &str) -> std::result::Result<String, String> {
    if raw.len() > INTENT_MAX_BYTES {
        return Err(format!(
            "must be at most {INTENT_MAX_BYTES} bytes, not {}",
            raw.len()
        ));
    }
    Ok(raw.to_owned())
}

/// Update the intent (and append declared scope paths) on an *existing*
/// session marker — the session belongs to `run`; this is the wrapped agent
/// reaching back into its own record via the `TOIMIJA_SESSION` handshake.
/// A `name` or `role` given replaces the declared one; one not given keeps
/// it. Advisory data only: never an assignment, never a lock. Returns the
/// updated marker.
pub fn declare_intent(
    root: &Path,
    id: &str,
    intent: String,
    scope: Vec<String>,
    name: Option<String>,
    role: Option<String>,
) -> Result<SessionMarker> {
    anyhow::ensure!(
        is_valid_session_id(id),
        "invalid session id `{id}` — expected the `<unix-secs>-<pid>` shape from TOIMIJA_SESSION"
    );
    let marker_path = root.join(SESSIONS_SUBDIR).join(id).join("session.json");
    let raw = fs::read_to_string(&marker_path).with_context(|| {
        format!(
            "no session marker at {} — is the session still open?",
            marker_path.display()
        )
    })?;
    let mut marker: SessionMarker = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", marker_path.display()))?;
    // WP-08B TOI-001 (ratified 2026-12-27): a marker whose id disagrees with
    // its directory is not written — the declaration refuses a mismatched
    // identity rather than echoing it.
    anyhow::ensure!(
        marker.id == id,
        "session marker at {} records id {} but its directory is {id}; refusing to write a mismatched marker",
        marker_path.display(),
        marker.id
    );
    // T-7: the declared intent is bounded, at the write path too — a caller
    // that did not come through the CLI's value parser is held to the same
    // limit.
    let intent = intent_text(&intent).map_err(anyhow::Error::msg)?;
    marker.intent = Some(intent);
    if name.is_some() {
        marker.name = name;
    }
    if role.is_some() {
        marker.role = role;
    }
    for path in scope {
        if !marker.scope.contains(&path) {
            marker.scope.push(path);
        }
    }
    // Declaring intent is evidence of life: stamp the heartbeat too.
    marker.last_seen_at = Some(now_secs());
    let json = serde_json::to_string_pretty(&marker)?;
    crate::owned::replace(root, &marker_path, format!("{json}\n").as_bytes())
        .context("failed to write the session marker")?;
    Ok(marker)
}

/// Seconds since the Unix epoch; 0 if the system clock is before the epoch.
/// The fallback is warned about, not silent — a `0` here becomes a `0-<pid>`
/// session id and `started_at: 0`, which would otherwise read as mystery data.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_else(|error| {
            eprintln!(
                "toimija: system clock is before the Unix epoch ({error}); \
                 session timestamps fall back to 0"
            );
            0
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_marker(root: &Path, id: &str) -> SessionMarker {
        load_marker(&root.join(SESSIONS_SUBDIR).join(id)).unwrap()
    }

    #[test]
    fn session_id_is_timestamp_dash_pid() {
        assert_eq!(session_id(1782608449, 66987), "1782608449-66987");
    }

    #[test]
    fn session_id_validation_accepts_minted_ids_and_rejects_traversal() {
        assert!(is_valid_session_id("1782608449-66987"));
        assert!(!is_valid_session_id(""));
        assert!(!is_valid_session_id("no-dash-digits"));
        assert!(!is_valid_session_id("123-"));
        assert!(!is_valid_session_id("-123"));
        assert!(!is_valid_session_id("../../etc"));
        assert!(!is_valid_session_id("123-456/../../evil"));
    }

    #[test]
    fn declare_intent_updates_the_marker_and_appends_scope_deduped() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session::open(
            temp.path(),
            &["claude".to_string()],
            None,
            vec!["src/a.rs".to_string()],
        )
        .unwrap();

        // A marker with no heartbeat, so the stamp is provable.
        let marker_path = session.dir.join("session.json");
        let mut unstamped = read_marker(temp.path(), &session.id);
        unstamped.last_seen_at = None;
        fs::write(
            &marker_path,
            serde_json::to_string_pretty(&unstamped).unwrap(),
        )
        .unwrap();

        let marker = declare_intent(
            temp.path(),
            &session.id,
            "closing tracker issues".to_string(),
            vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
            None,
            None,
        )
        .unwrap();
        assert_eq!(marker.intent.as_deref(), Some("closing tracker issues"));
        // Scope appends without duplicating the launch-time declaration.
        assert_eq!(marker.scope, vec!["src/a.rs", "src/b.rs"]);
        // Declaring intent is evidence of life: the heartbeat is stamped.
        assert!(marker.last_seen_at.unwrap() >= marker.started_at);
    }

    #[test]
    fn touch_stamps_last_seen_and_leaves_a_missing_marker_alone() {
        let temp = tempfile::tempdir().unwrap();
        let session =
            Session::open(temp.path(), &["claude".to_string()], None, Vec::new()).unwrap();
        let marker_path = session.dir.join("session.json");
        let mut unstamped = read_marker(temp.path(), &session.id);
        unstamped.last_seen_at = None;
        fs::write(
            &marker_path,
            serde_json::to_string_pretty(&unstamped).unwrap(),
        )
        .unwrap();

        touch(temp.path(), &session.id).unwrap();
        let stamped = read_marker(temp.path(), &session.id);
        assert!(stamped.last_seen_at.unwrap() >= stamped.started_at);

        // An ended session's marker is gone: nothing to stamp, nothing made.
        session.end().unwrap();
        touch(temp.path(), &stamped.id).unwrap();
        assert!(!temp.path().join(SESSIONS_SUBDIR).join(&stamped.id).exists());
        touch(temp.path(), "999-999").unwrap();
    }

    #[test]
    fn touch_surfaces_a_corrupt_marker_instead_of_silently_skipping() {
        let temp = tempfile::tempdir().unwrap();
        let session =
            Session::open(temp.path(), &["claude".to_string()], None, Vec::new()).unwrap();
        // Unreadable ≠ missing. A corrupt marker must error (`run` reports
        // it) — heartbeats silently stopping is how a live session gets
        // misreported stale.
        fs::write(session.dir.join("session.json"), "not json").unwrap();
        let error = touch(temp.path(), &session.id).unwrap_err();
        assert!(error.to_string().contains("failed to parse"));
    }

    /// WP-08B TOI-001 (ratified 2026-12-27): a marker whose id disagrees
    /// with its directory is never stamped or written. The cross-checks
    /// removed, both writes would succeed and this test goes red.
    #[test]
    fn a_mismatched_marker_is_never_stamped_or_written() {
        let temp = tempfile::tempdir().unwrap();
        let session =
            Session::open(temp.path(), &["claude".to_string()], None, Vec::new()).unwrap();
        // The marker records another id than its directory.
        let marker_path = session.dir.join("session.json");
        let mut mismatched = read_marker(temp.path(), &session.id);
        mismatched.id = "999-999".to_string();
        fs::write(
            &marker_path,
            serde_json::to_string_pretty(&mismatched).unwrap(),
        )
        .unwrap();

        let error = touch(temp.path(), &session.id).unwrap_err();
        assert!(error.to_string().contains("mismatched"), "{error}");
        let error = declare_intent(
            temp.path(),
            &session.id,
            "intent".to_string(),
            Vec::new(),
            None,
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("mismatched"), "{error}");
        // Nothing was rewritten.
        assert_eq!(read_marker(temp.path(), &session.id).id, "999-999");
    }

    #[test]
    fn end_removes_the_marker_and_returns_what_the_session_declared_while_it_ran() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = Session::open(
            temp.path(),
            &["claude".to_string()],
            Some("launch intent".to_string()),
            vec!["src/a.rs".to_string()],
        )
        .unwrap();
        session
            .record_git(Some("feature".to_string()), Some("abc123".to_string()))
            .unwrap();
        declare_intent(
            temp.path(),
            &session.id,
            "declared mid-session".to_string(),
            vec!["src/b.rs".to_string()],
            None,
            None,
        )
        .unwrap();
        let dir = session.dir.clone();

        let last = session.end().unwrap();

        assert!(!dir.exists(), "an ended session leaves no marker behind");
        assert_eq!(last.intent.as_deref(), Some("declared mid-session"));
        assert_eq!(last.scope, vec!["src/a.rs", "src/b.rs"]);
        assert_eq!(last.branch.as_deref(), Some("feature"));
        assert_eq!(last.head.as_deref(), Some("abc123"));
    }

    #[test]
    fn open_writes_the_marker_with_the_agent_intent_scope_and_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session::open(
            temp.path(),
            &["claude".to_string(), "--flag".to_string()],
            Some("add sessions".to_string()),
            vec!["src/session.rs".to_string()],
        )
        .unwrap();

        let opened = read_marker(temp.path(), &session.id);
        assert_eq!(opened.pid, std::process::id());
        assert_eq!(opened.agent, vec!["claude", "--flag"]);
        assert_eq!(opened.branch, None);
        assert_eq!(opened.head, None);
        assert_eq!(opened.intent.as_deref(), Some("add sessions"));
        assert_eq!(opened.scope, vec!["src/session.rs"]);
        assert_eq!(opened.worktree, temp.path().display().to_string());
    }

    #[test]
    fn env_names_the_session_and_its_repository_and_no_packet_file() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session::open(temp.path(), &["codex".to_string()], None, Vec::new()).unwrap();
        let env = session.env();
        let get = |key: &str| {
            env.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };

        assert_eq!(get("TOIMIJA_RUN").as_deref(), Some("1"));
        assert_eq!(get("TOIMIJA_SESSION"), Some(session.id.clone()));
        assert_eq!(get("TOIMIJA_RUN_ID"), Some(session.id.clone()));
        assert_eq!(
            get("TOIMIJA_REPO_ROOT"),
            Some(temp.path().display().to_string())
        );
        assert_eq!(
            get("TOIMIJA_WORK_STARTED_ID"),
            Some(format!("work-{}", session.id))
        );
        assert_eq!(env.len(), 5, "{env:?}");
    }

    /// T-7: the intent is bounded in bytes, and multiline is allowed —
    /// unlike a name or role, which is one short line.
    #[test]
    fn the_intent_is_bounded_in_bytes_and_may_span_lines() {
        assert_eq!(intent_text("why").unwrap(), "why");
        // Exactly the limit passes; one byte over is refused, said.
        let at_limit = "x".repeat(INTENT_MAX_BYTES);
        assert_eq!(intent_text(&at_limit).unwrap(), at_limit);
        let over = "x".repeat(INTENT_MAX_BYTES + 1);
        let error = intent_text(&over).unwrap_err();
        assert!(
            error.contains(&format!("at most {INTENT_MAX_BYTES} bytes")),
            "{error}"
        );
        // The limit is bytes, not characters: a multibyte character counts
        // its full UTF-8 width.
        let multibyte = "é".repeat(INTENT_MAX_BYTES / 2 + 1);
        assert!(intent_text(&multibyte).is_err());
        // Multiline is allowed (a label would refuse it).
        let multiline = format!("first line\nsecond line\n{}", "y".repeat(100));
        assert_eq!(intent_text(&multiline).unwrap(), multiline);
        assert!(label("first\nsecond").is_err());
    }

    /// T-7: the write path holds the same limit as the CLI's value parser.
    #[test]
    fn declare_intent_refuses_an_over_limit_intent() {
        let temp = tempfile::tempdir().unwrap();
        let session =
            Session::open(temp.path(), &["claude".to_string()], None, Vec::new()).unwrap();
        let over = "x".repeat(INTENT_MAX_BYTES + 1);
        let error =
            declare_intent(temp.path(), &session.id, over, Vec::new(), None, None).unwrap_err();
        assert!(error.to_string().contains("at most"), "{error}");
        // Nothing was written: the marker keeps its previous intent.
        assert_eq!(read_marker(temp.path(), &session.id).intent, None);
    }
}
