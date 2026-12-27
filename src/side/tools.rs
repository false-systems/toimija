//! What the other tools know, for the pane: the agent sessions vessa has
//! read and what ohjaa says of the knowledge here.
//!
//! Each is asked through its own command and may be absent: a tool that is
//! not installed, fails or reads only part is said so, never shown as none.
//! Nothing here reads a conversation: vessa gives numbers and places only.

use std::io::Read as _;
use std::path::Path;
#[cfg(unix)]
use std::process::ChildStdout;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// The part of `vessa digest --json` the pane shows.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Digest {
    pub schema: String,
    /// One entry for each agent session running now.
    #[serde(default)]
    pub live: Vec<String>,
    #[serde(default)]
    pub by_agent: Vec<ByAgent>,
    #[serde(default)]
    pub sessions: Vec<Session>,
    #[serde(default)]
    pub warnings: Vec<serde_json::Value>,
    /// When vessa collected the snapshot these numbers come from (UTC,
    /// RFC 3339). Asked with `--no-collect`, it can be old.
    #[serde(default)]
    pub collected_at: Option<String>,
    /// `false` when vessa has collected nothing yet, and so has no numbers.
    #[serde(default)]
    pub collected: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ByAgent {
    pub agent: String,
    #[serde(default)]
    pub sessions: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Session {
    pub agent: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub last_at: Option<String>,
    #[serde(default)]
    pub subagents: Option<u64>,
}

/// What vessa said, and whether it said it could not read everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agents {
    pub digest: Digest,
    pub partial: bool,
}

/// What `ohjaa check` said of the knowledge here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Knowledge {
    /// Its summary line, as ohjaa wrote it.
    pub summary: String,
    /// What it flagged as maybe no longer holding, a line each.
    pub flags: Vec<String>,
}

/// What both tools said, or why one said nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub agents: Result<Agents, String>,
    pub knowledge: Result<Knowledge, String>,
}

impl Facts {
    /// Ask both tools for what they already know: vessa's snapshot as it is,
    /// never a collect. Can still take a second or two; call it off the
    /// thread that draws.
    pub fn read(root: &Path) -> Self {
        Self {
            agents: read_agents(root),
            knowledge: read_knowledge(root),
        }
    }
}

/// WP-08B TOI-004 (owner-ratified 2026-12-27): every side-pane tool child
/// gets a 10-second deadline and a 1 MiB stdout cap. On either bound being
/// hit the child is killed and reaped and the pane says the tool did not
/// answer — a said partial gap, never a silent empty default.
const TOOL_DEADLINE: Duration = Duration::from_secs(10);
const TOOL_OUTPUT_CAP: usize = 1 << 20;

fn run(tool: &str, args: &[&str], root: &Path) -> Result<(i32, String), String> {
    run_bounded(tool, args, root, TOOL_DEADLINE, TOOL_OUTPUT_CAP)
}

/// [`run`] with the bounds passed in, so a test can ask for small ones.
fn run_bounded(
    tool: &str,
    args: &[&str],
    root: &Path,
    deadline: Duration,
    cap: usize,
) -> Result<(i32, String), String> {
    wait_bounded(tool, spawn(tool, args, root)?, deadline, cap)
}

/// Start the tool with stdin and stderr null and its stdout piped.
fn spawn(tool: &str, args: &[&str], root: &Path) -> Result<Child, String> {
    Command::new(tool)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("{tool} is not installed"),
            _ => format!("{tool} could not be started: {error}"),
        })
}

/// Wait for the child under a deadline and an output cap, reading its
/// stdout as it goes. On either bound being hit the child is killed and
/// reaped and the bound hit is said: a tool that does not answer is a said
/// gap in the pane, never a silent empty default.
///
/// A child that floods the pipe is read past while the wait is polled: a
/// full pipe would block it, and a blocked child would look like a timeout
/// rather than the over-cap answer it is.
fn wait_bounded(
    tool: &str,
    mut child: Child,
    deadline: Duration,
    cap: usize,
) -> Result<(i32, String), String> {
    let mut pipe = child.stdout.take().expect("stdout is piped");
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the descriptor is this process's own open pipe; F_SETFL
        // with O_NONBLOCK only changes how a read waits, not what it reads.
        unsafe {
            libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
        }
    }
    let start = Instant::now();
    let mut out: Vec<u8> = Vec::new();
    #[cfg(unix)]
    let mut buf = [0u8; 8192];
    let status = loop {
        #[cfg(unix)]
        drain(tool, &mut pipe, &mut buf, &mut out, cap, &mut child)?;
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                stop(&mut child);
                return Err(format!("{tool} could not be waited on: {error}"));
            }
        }
        if start.elapsed() >= deadline {
            stop(&mut child);
            return Err(format!("{tool} did not answer within {}", span(deadline)));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    // The child has exited: everything it wrote is in the pipe already.
    #[cfg(unix)]
    drain(tool, &mut pipe, &mut buf, &mut out, cap, &mut child)?;
    #[cfg(not(unix))]
    {
        // No non-blocking pipes off Unix: the output is read once the child
        // has exited, still under the cap. A child that flooded a full pipe
        // blocks until the deadline above kills it, and is said to have not
        // answered.
        let read = (&mut pipe).take(cap as u64 + 1).read_to_end(&mut out);
        if let Err(error) = read {
            stop(&mut child);
            return Err(format!("{tool} could not be read: {error}"));
        }
        if out.len() > cap {
            stop(&mut child);
            return Err(format!("{tool} answered over the {} bound", size(cap)));
        }
    }
    let code = status.code().unwrap_or(-1);
    Ok((code, String::from_utf8_lossy(&out).into_owned()))
}

/// Read what the child has written so far into `out`, under the cap.
/// Returns when the pipe is drained or at the end of its output; over the
/// cap or on a read error the child is killed and reaped and the bound hit
/// is said.
#[cfg(unix)]
fn drain(
    tool: &str,
    pipe: &mut ChildStdout,
    buf: &mut [u8],
    out: &mut Vec<u8>,
    cap: usize,
    child: &mut Child,
) -> Result<(), String> {
    loop {
        match pipe.read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > cap {
                    stop(child);
                    return Err(format!("{tool} answered over the {} bound", size(cap)));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) => {
                stop(child);
                return Err(format!("{tool} could not be read: {error}"));
            }
        }
    }
}

/// Kill the child and reap it, whatever state it is in; one already reaped
/// is left as it is.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A span of time as the pane says it: `10s`, `200ms`.
fn span(deadline: Duration) -> String {
    if deadline.subsec_nanos() == 0 {
        format!("{}s", deadline.as_secs())
    } else {
        format!("{}ms", deadline.as_millis())
    }
}

/// An output cap as the pane says it: `1 MiB`, `1 KiB`.
fn size(cap: usize) -> String {
    if cap.is_multiple_of(1 << 20) {
        format!("{} MiB", cap >> 20)
    } else if cap.is_multiple_of(1 << 10) {
        format!("{} KiB", cap >> 10)
    } else {
        format!("{cap} B")
    }
}

/// What `side` asks vessa: the last day, as JSON, from the snapshot vessa
/// already has. Without `--no-collect` vessa starts a collect of its own
/// when its snapshot is old, which reads every repository and asks the
/// network; the pane says how old the snapshot is instead.
const DIGEST_ARGS: &[&str] = &["digest", "--since", "24h", "--json", "--no-collect"];

fn read_agents(root: &Path) -> Result<Agents, String> {
    read_agents_with("vessa", root)
}

fn read_agents_with(vessa: &str, root: &Path) -> Result<Agents, String> {
    let (code, out) = run(vessa, DIGEST_ARGS, root)?;
    agents_from(code, &out)
}

/// vessa exits 4 when it read only part: its numbers are kept and marked.
fn agents_from(code: i32, out: &str) -> Result<Agents, String> {
    if code != 0 && code != 4 {
        return Err(format!("vessa digest failed (exit {code})"));
    }
    let digest: Digest = serde_json::from_str(out)
        .map_err(|error| format!("vessa digest was not understood: {error}"))?;
    if digest.schema != "vessa-digest.v2" {
        return Err("unsupported vessa digest schema; expected vessa-digest.v2".into());
    }
    if digest.collected == Some(false) {
        return Err("vessa has collected nothing yet: run vessa collect".to_string());
    }
    let partial = code == 4 || !digest.warnings.is_empty();
    Ok(Agents { digest, partial })
}

fn read_knowledge(root: &Path) -> Result<Knowledge, String> {
    let (code, out) = run("ohjaa", &["check"], root)?;
    knowledge_from(&out).ok_or_else(|| format!("ohjaa check gave no summary (exit {code})"))
}

/// The `summary` line of `ohjaa check` and its `flag` lines, without
/// their labels.
fn knowledge_from(out: &str) -> Option<Knowledge> {
    let labelled = |label: &'static str| {
        out.lines()
            .filter_map(move |line| line.strip_prefix(label))
            .map(|rest| rest.trim().to_string())
            .filter(|rest| !rest.is_empty())
    };
    Some(Knowledge {
        summary: labelled("summary").next()?,
        flags: labelled("flag").collect(),
    })
}

/// Unix seconds of a UTC time as vessa writes it (`2026-11-26T12:50:25…Z`
/// or `…+00:00`). Any other offset is not guessed at.
fn unix_seconds(stamp: &str) -> Option<u64> {
    let utc = stamp.ends_with('Z') || stamp.ends_with("+00:00");
    let bytes = stamp.as_bytes();
    if !utc || bytes.len() < 20 || bytes[10] != b'T' {
        return None;
    }
    let number = |from: usize, to: usize| stamp.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    // Days from the civil date (proleptic Gregorian).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
}

/// A length of time short enough for a column.
pub fn ago(seconds: u64) -> String {
    match seconds {
        0..=119 => "now".to_string(),
        120..=3_599 => format!("{}m", seconds / 60),
        3_600..=172_799 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// How long ago vessa collected the snapshot it answered from, as of `now`
/// in Unix seconds; `None` when it did not say or said it in another form.
pub fn collected_ago(digest: &Digest, now: u64) -> Option<u64> {
    let at = unix_seconds(digest.collected_at.as_deref()?)?;
    Some(now.saturating_sub(at))
}

/// How long ago a session last wrote, as of `now` in Unix seconds.
pub fn age(last_at: Option<&str>, now: u64) -> String {
    match last_at.and_then(unix_seconds) {
        Some(at) => ago(now.saturating_sub(at)),
        None => "?".to_string(),
    }
}

/// Where a session works: the folder's own name.
pub fn place(cwd: Option<&str>) -> String {
    cwd.and_then(|cwd| Path::new(cwd).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "?".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = r#"{
        "schema": "vessa-digest.v2",
        "live": ["claude"],
        "by_agent": [
            {"agent": "claude", "sessions": 2},
            {"agent": "opencode", "sessions": 1}
        ],
        "sessions": [
            {"agent": "opencode", "cwd": "/work/alpha", "last_at": "2026-01-02T00:00:00Z",
             "subagents": 0},
            {"agent": "claude", "cwd": "/work/a-very-long-folder-name", "last_at": "2026-01-02T11:59:30.250+00:00",
             "subagents": 3},
            {"agent": "claude", "cwd": "/work/beta", "last_at": "2026-01-02T11:00:00Z",
             "subagents": 0}
        ],
        "warnings": [],
        "collected_at": "2026-01-02T11:30:00+00:00"
    }"#;
    /// 2026-01-02T12:00:00Z.
    const NOON: u64 = 1_767_355_200;

    #[test]
    fn a_time_is_read_as_utc_and_another_offset_is_not_guessed() {
        assert_eq!(unix_seconds("2026-01-02T12:00:00Z"), Some(NOON));
        assert_eq!(unix_seconds("2026-01-02T12:00:00.123+00:00"), Some(NOON));
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("2026-01-02T12:00:00+02:00"), None);
        assert_eq!(unix_seconds("yesterday"), None);
    }

    #[test]
    fn an_age_is_short_and_an_unreadable_time_is_unknown() {
        assert_eq!(age(Some("2026-01-02T11:59:30Z"), NOON), "now");
        assert_eq!(age(Some("2026-01-02T11:00:00Z"), NOON), "1h");
        assert_eq!(age(Some("2026-01-02T11:30:00Z"), NOON), "30m");
        assert_eq!(age(Some("2025-12-29T12:00:00Z"), NOON), "4d");
        assert_eq!(age(None, NOON), "?");
        assert_eq!(age(Some("soon"), NOON), "?");
    }

    #[test]
    fn a_partial_read_is_marked_and_a_failure_is_not_an_empty_day() {
        let whole = agents_from(0, DIGEST).expect("the digest is read");
        assert!(!whole.partial);
        assert_eq!(whole.digest.sessions.len(), 3);
        assert_eq!(whole.digest.by_agent[1].sessions, Some(1));
        assert!(
            agents_from(4, DIGEST)
                .expect("partial numbers are kept")
                .partial
        );
        assert_eq!(
            agents_from(1, "").unwrap_err(),
            "vessa digest failed (exit 1)"
        );
        assert!(agents_from(0, "not json").is_err());
        assert!(agents_from(0, &DIGEST.replace("vessa-digest.v2", "vessa-digest.v1")).is_err());
        // A vessa that has collected nothing has no numbers: not a quiet day.
        assert_eq!(
            agents_from(4, r#"{"schema": "vessa-digest.v2", "collected": false}"#).unwrap_err(),
            "vessa has collected nothing yet: run vessa collect"
        );
        assert_eq!(
            whole.digest.collected_at.as_deref(),
            Some("2026-01-02T11:30:00+00:00")
        );
        assert_eq!(place(Some("/work/alpha")), "alpha");
        assert_eq!(place(None), "?");
    }

    #[cfg(unix)]
    #[test]
    fn vessa_is_asked_for_what_it_has_and_never_made_to_collect() {
        let dir = tempfile::tempdir().unwrap();
        // Give the existing shell a script as its first argument ("digest").
        // Executing a freshly written file can race an inherited write handle
        // on Linux (ETXTBSY). Here $0 and "$@" record the entire argument list.
        std::fs::write(dir.path().join("digest.json"), DIGEST).unwrap();
        std::fs::write(
            dir.path().join("digest"),
            "printf '%s\\n' \"$0\" \"$@\" >args\ncat digest.json\n",
        )
        .unwrap();
        let agents = read_agents_with("/bin/sh", dir.path()).expect("read");
        assert_eq!(agents.digest.sessions.len(), 3);
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        // Without `--no-collect` vessa starts a collect of its own when its
        // snapshot is old, which runs git, sykli and the network.
        assert!(args.contains(&"--no-collect"), "{args:?}");
        assert_eq!(args[..4], ["digest", "--since", "24h", "--json"]);
    }

    #[test]
    fn ohjaas_summary_and_what_it_flagged_are_kept_as_it_wrote_them() {
        let out = "scope    mine  /somewhere\nflag     one-rule: names a thing that is gone\n\
                   summary  3 current, 1 waiting for a decision\n";
        assert_eq!(
            knowledge_from(out),
            Some(Knowledge {
                summary: "3 current, 1 waiting for a decision".to_string(),
                flags: vec!["one-rule: names a thing that is gone".to_string()],
            })
        );
        assert_eq!(knowledge_from("scope  mine\n"), None);
        assert_eq!(ago(60), "now");
        assert_eq!(ago(7_200), "2h");
    }

    /// WP-08B TOI-004: a child that sleeps past the deadline is killed and
    /// reaped, and the pane says the tool did not answer.
    #[cfg(unix)]
    #[test]
    fn a_child_that_sleeps_past_the_deadline_is_killed_reaped_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let child = spawn("/bin/sh", &["-c", "sleep 30"], dir.path()).expect("spawns");
        let pid = libc::pid_t::try_from(child.id()).expect("a pid fits");
        let start = Instant::now();
        let said = wait_bounded(
            "/bin/sh",
            child,
            Duration::from_millis(200),
            TOOL_OUTPUT_CAP,
        )
        .unwrap_err();
        assert_eq!(said, "/bin/sh did not answer within 200ms");
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the wait outlasted the deadline instead of killing the child"
        );
        // Reaped, not left as a zombie: the kernel keeps no record of the
        // pid, where a zombie would still answer.
        // SAFETY: signal 0 only asks whether the pid exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    /// WP-08B TOI-004: a child that floods stdout past the cap is killed
    /// and said to have answered over the bound, not read whole.
    #[cfg(unix)]
    #[test]
    fn a_child_that_floods_past_the_cap_is_killed_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let said = run_bounded(
            "/bin/sh",
            &["-c", "yes x | head -c 100000"],
            dir.path(),
            Duration::from_secs(10),
            1 << 10,
        )
        .unwrap_err();
        assert_eq!(said, "/bin/sh answered over the 1 KiB bound");
    }

    /// A fast child still returns its output and exit code, and no output
    /// is an answer too, not a gap.
    #[cfg(unix)]
    #[test]
    fn a_fast_child_still_returns_its_output_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let (code, out) = run_bounded(
            "/bin/sh",
            &["-c", "printf 'hello'; exit 3"],
            dir.path(),
            Duration::from_secs(10),
            TOOL_OUTPUT_CAP,
        )
        .expect("a fast child answers");
        assert_eq!(code, 3);
        assert_eq!(out, "hello");
        let (code, out) = run_bounded(
            "/bin/sh",
            &["-c", "exit 0"],
            dir.path(),
            Duration::from_secs(10),
            TOOL_OUTPUT_CAP,
        )
        .expect("no output is an answer too");
        assert_eq!((code, out.as_str()), (0, ""));
    }
}
