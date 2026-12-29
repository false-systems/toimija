//! Shared helpers for the CLI integration tests.
//!
//! `run_git` and `git_available` spawn the real `git` binary. `run_git`
//! deliberately scrubs the `GIT_*` environment so a fixture can **never** act on
//! the ambient repository.
//!
//! Why this matters: when these tests run under git's own pre-commit hook, git
//! exports `GIT_DIR`/`GIT_INDEX_FILE`/`GIT_WORK_TREE`/... pointing at the real
//! repo. An un-scrubbed `git init` in a tempdir would then mutate that real repo
//! instead of its sandbox — observed in practice flipping `core.bare = true` and
//! bricking a sibling worktree mid-session (worktrees share one `.git`, so the
//! blast radius crosses worktrees). Scrubbing keeps every fixture hermetic.

#![allow(dead_code)]

use std::path::Path;
use std::process::Command;

pub mod fixture;
pub mod scenarios;

/// Git environment variables that redirect git at a specific repo, index, or
/// worktree. A leaked value (e.g. inherited from a pre-commit hook) would make a
/// fixture's `git` operate on the ambient repo instead of its own `cwd`.
const REDIRECTING_GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
];

/// A `git` command pinned to `cwd` with the redirecting environment scrubbed, so
/// it can only ever act on the repo at `cwd`. Public so the isolation regression
/// test can assert the scrub directly.
pub fn git_at(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(cwd);
    for var in REDIRECTING_GIT_ENV {
        command.env_remove(var);
    }
    command
}

/// Whether `git` is on PATH. Reads `git --version` only; touches no repository.
pub fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The default-off opt-in shadow gates (T-2/T-3 durable-envelope shadow
/// `TOIMIJA_ENVELOPES_V1`, T-5 sessions-schema shadow `TOIMIJA_SESSIONS_V1`).
/// A caller shell with either set leaks it into every spawned `toimija` and
/// flips assertions about default behavior, so test commands scrub both:
/// the gate is an explicit probe parameter, set only by the test that means
/// to probe it — never read from the caller's environment (review finding:
/// the default-off tests inherited the caller shadow env). The sweep covers
/// every test that runs a gate-sensitive subcommand — `intent`, `handover`,
/// `sessions --json` — directly or as a wrapped child (a child inherits the
/// outer command's scrubbed environment).
pub const DEFAULT_OFF_GATE_ENV: [&str; 2] = ["TOIMIJA_ENVELOPES_V1", "TOIMIJA_SESSIONS_V1"];

/// Scrub the default-off shadow gates from an assert_cmd command that
/// spawns `toimija` (see [`DEFAULT_OFF_GATE_ENV`]). A probe test sets the
/// gate explicitly afterwards, which overrides the removal.
pub fn scrub_default_off_gates(command: &mut assert_cmd::Command) {
    for var in DEFAULT_OFF_GATE_ENV {
        command.env_remove(var);
    }
}

/// The same scrub for a std command (see [`DEFAULT_OFF_GATE_ENV`]).
pub fn scrub_default_off_gates_std(command: &mut Command) {
    for var in DEFAULT_OFF_GATE_ENV {
        command.env_remove(var);
    }
}

/// A `toimija` command for tests: the binary with the default-off shadow
/// gates scrubbed (see [`DEFAULT_OFF_GATE_ENV`]), so a caller shell can
/// never flip a test's default behavior. Probe tests set the gate
/// explicitly afterwards, which overrides the removal.
pub fn toimija_command() -> assert_cmd::Command {
    let mut command = assert_cmd::Command::cargo_bin("toimija").unwrap();
    scrub_default_off_gates(&mut command);
    command
}

/// Run `git <args>` in `path`, asserting success. Hermetic: see module docs.
pub fn run_git(path: &Path, args: &[&str]) {
    let output = git_at(path).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The command's exit code, or why it is not a usable outcome: a signal
/// (no code) and a panic (101) are never safe outcomes.
fn exit_code(output: &std::process::Output) -> Result<i32, String> {
    match output.status.code() {
        None => Err("terminated by a signal (no exit code)".to_string()),
        Some(101) => Err("panicked (exit 101)".to_string()),
        Some(code) => Ok(code),
    }
}

/// Documented exit codes (docs/reference.md and `toimija --help`: "0 done;
/// 1 failed; 2 wrong usage; 3 refused; 4 partial; 75 busy"). The refusal
/// codes are exactly 1..=4 — 1 failed, 2 wrong usage, 3 refused, 4 partial;
/// 75 is reserved, and anything undocumented is not a safe outcome either.
fn is_documented_refusal(code: i32) -> bool {
    matches!(code, 1..=4)
}

/// Whether a character must never appear raw in human-facing output. This
/// mirrors `concealed_or_display_altering` in src/path_codec.rs exactly:
/// control characters (Cc) and the format characters that reorder, overlay,
/// conceal or break display — the bidi controls (U+061C, U+200E–U+200F,
/// U+202A–U+202E, U+2066–U+2069), the invisible spacers (U+00AD, U+200B,
/// U+FEFF) and the line and paragraph separators (U+2028, U+2029), which
/// forge a line in line-oriented consumers. A raw bidi control, invisible
/// spacer or line separator is as much an injection as a raw ESC:
/// `char::is_control` alone (Cc only) was the blind spot this oracle shared
/// with the renderer until WP-04 review found it.
fn raw_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'
            | '\u{200E}' | '\u{200F}'
            | '\u{2028}' | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
        )
}

/// Both streams must be safe whatever the outcome: no raw control or
/// display-altering format characters (a newline is the listing's own) and no
/// line forged from declared text. `forged` names the leading text of the
/// lines the hostile input tries to forge. Checking stderr too matters: an
/// error message that echoes raw hostile input is itself an escape-injection
/// boundary.
fn check_streams_safe(output: &std::process::Output, forged: &[&str]) -> Result<(), String> {
    for (name, bytes) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
        let text = String::from_utf8_lossy(bytes);
        let controls: Vec<char> = text
            .chars()
            .filter(|c| *c != '\n' && raw_unsafe_char(*c))
            .collect();
        if !controls.is_empty() {
            return Err(format!(
                "raw control or display-altering characters emitted on {name}: {controls:?} in {text:?}"
            ));
        }
        for line in text.lines() {
            let candidate = line.trim_start();
            for marker in forged {
                if candidate.starts_with(marker) {
                    return Err(format!(
                        "forged line {line:?} emitted on {name} in {text:?}"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// All visible, non-lossy control-character indicator spans in `text`, as
/// char ranges (start inclusive, end exclusive). Forms: backslash escapes
/// (`\n`, `\u{1b}`, `\u001b`, `\x1b`, `\e`, …), Unicode control pictures
/// (U+2400–U+241F), caret notation (`^[`, `^M`), angle-bracket names
/// (`<ESC>`, `<NL>`), and percent encodings (`%0A`, `%1B`). The replacement
/// character U+FFFD is deliberately NOT an indicator: it is lossy, so
/// "sanitizing" by replacement would silently destroy the hostile text.
fn indicator_spans(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let hex_at = |at: usize| chars.get(at).is_some_and(|c| c.is_ascii_hexdigit());
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let end = match chars[i] {
            '\\' => match chars.get(i + 1) {
                Some('u') if chars.get(i + 2) == Some(&'{') => {
                    // \u{1b}: through the closing brace.
                    let mut j = i + 3;
                    while j < chars.len() && chars[j] != '}' && j - i <= 10 {
                        j += 1;
                    }
                    if chars.get(j) == Some(&'}') {
                        Some(j + 1)
                    } else {
                        Some(i + 2)
                    }
                }
                Some('u') if hex_at(i + 2) && hex_at(i + 3) && hex_at(i + 4) && hex_at(i + 5) => {
                    Some(i + 6)
                }
                Some('x') if hex_at(i + 2) && hex_at(i + 3) => Some(i + 4),
                Some('n' | 'r' | 't' | 'e' | '0' | '\\') => Some(i + 2),
                _ => None,
            },
            '\u{2400}'..='\u{241f}' => Some(i + 1),
            '^' if matches!(chars.get(i + 1), Some('@'..='_' | '?')) => Some(i + 2),
            '<' => {
                // <ESC>, <NL>, <LF>, <CR>, <TAB>, <NUL> …: a short uppercase name.
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_uppercase() && j - i <= 9 {
                    j += 1;
                }
                if j - i >= 3 && chars.get(j) == Some(&'>') {
                    Some(j + 1)
                } else {
                    None
                }
            }
            '%' if hex_at(i + 1) && hex_at(i + 2) => Some(i + 3),
            _ => None,
        };
        match end {
            Some(end) => {
                spans.push((i, end));
                i = end;
            }
            None => i += 1,
        }
    }
    spans
}

/// WP-00 T1 span-specific escape evidence: an indicator span must overlap the
/// hostile marker span or lie within 2 characters of its boundaries (tolerating
/// a quote or space wrapper) — an indicator coincidentally elsewhere on the
/// same line does not count. Notation-neutral: any form `indicator_spans`
/// recognizes satisfies this.
pub fn marker_escape_evidence(line: &str, marker: &str) -> bool {
    const ADJACENCY: usize = 2;
    let line_chars: Vec<char> = line.chars().collect();
    let marker_chars: Vec<char> = marker.chars().collect();
    if marker_chars.is_empty() || line_chars.len() < marker_chars.len() {
        return false;
    }
    let spans = indicator_spans(line);
    for start in 0..=(line_chars.len() - marker_chars.len()) {
        if line_chars[start..start + marker_chars.len()] != marker_chars[..] {
            continue;
        }
        let end = start + marker_chars.len();
        for &(indicator_start, indicator_end) in &spans {
            let gap = if indicator_end <= start {
                start - indicator_end
            } else {
                // After the marker span, or overlapping it (saturates to 0).
                indicator_start.saturating_sub(end)
            };
            if gap <= ADJACENCY {
                return true;
            }
        }
    }
    false
}

/// WP-00 T1 structure-neutral alternative to an inline indicator: an explicit
/// escape/sanitization notice that names the affected field, session or
/// marker (one of `names`, case-insensitive) on the same line as
/// escape/sanitization language. A notice makes the transformation explicit,
/// so silent stripping still fails while a disclosed one passes.
pub fn sanitization_notice(text: &str, names: &[&str]) -> bool {
    text.lines().any(|line| {
        let lower = line.to_lowercase();
        names
            .iter()
            .any(|name| lower.contains(&name.to_lowercase()))
            && [
                "escaped",
                "escaping",
                "sanitized",
                "sanitised",
                "control character",
            ]
            .iter()
            .any(|word| lower.contains(word))
    })
}

/// Which of the two allowed outcomes a command took with hostile text.
pub enum HostileOutcome {
    /// The text was accepted and emitted: safe, visible, escaped.
    Emitted,
    /// The text was refused or the state was reported partial, explicitly.
    Refused,
}

/// WP-00 finding T1 outcome evaluation. Until the output policy is ratified,
/// exactly two outcomes are allowed for hostile declared text:
///
/// - **Emission** (exit 0 done, or 4 partial): both streams safe; every
///   marker word remains VISIBLE, with escape evidence that is span-specific
///   — an indicator within or adjacent to the marker span
///   (`marker_escape_evidence`), so a coincidental indicator elsewhere on the
///   line does not count — or an explicit escape/sanitization notice naming
///   the affected field (`sanitization_notice`); and `section` (the session,
///   handover or workspace section that carries the text) is still present,
///   so silent section removal fails. Silent stripping, truncation and
///   line-joining fail both ways.
/// - **Refusal** (a documented code: 1 failed, 2 wrong usage, 3 refused, 4
///   partial — never a signal, panic 101, reserved 75 or an undocumented
///   code): both streams safe, and an error or gap in stdout or stderr names
///   one of `names` (the affected field, session or marker), so a silent
///   exit-0 drop and unrelated failures both fail.
///
/// Panics with both legs' reasons when neither holds. Returns which outcome
/// held so a two-command test (declare, then read back) can branch on it.
pub fn assert_hostile_outcome(
    output: &std::process::Output,
    markers: &[&str],
    section: &str,
    names: &[&str],
) -> HostileOutcome {
    if let Err(reason) = check_streams_safe(output, markers) {
        panic!("unsafe emission, which no outcome allows: {reason}");
    }
    let code = exit_code(output).unwrap_or_else(|reason| panic!("{reason}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // Emission leg.
    let emission = (|| -> Result<(), String> {
        if code != 0 && code != 4 {
            return Err(format!("emission requires exit 0 or 4, got {code}"));
        }
        let combined = format!("{stdout}\n{stderr}");
        for marker in markers {
            let line = stdout
                .lines()
                .find(|line| line.contains(marker))
                .ok_or_else(|| {
                    format!(
                        "marker {marker:?} is not visible in stdout (silent dropping?): {stdout:?}"
                    )
                })?;
            // A sanitization notice only excuses the marker whose field it
            // names: the field words tied to this marker are the names that
            // appear within the marker text itself (e.g. "intent" inside
            // "FORGED INTENT"), so a notice about one field cannot excuse a
            // different field stripped silently.
            let lower_marker = marker.to_lowercase();
            let field_names: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| lower_marker.contains(&name.to_lowercase()))
                .collect();
            let noticed = sanitization_notice(&combined, &field_names);
            if !noticed && !marker_escape_evidence(line, marker) {
                return Err(format!(
                    "marker {marker:?} has no escape indicator within or adjacent to its \
                     span and no sanitization notice names its field \
                     (silent stripping or joining?): {line:?}"
                ));
            }
        }
        if !stdout.contains(section) {
            return Err(format!(
                "section {section:?} is no longer present (silent section removal?): {stdout:?}"
            ));
        }
        Ok(())
    })();
    if emission.is_ok() {
        return HostileOutcome::Emitted;
    }

    // Refusal leg.
    let refusal = (|| -> Result<(), String> {
        if !is_documented_refusal(code) {
            return Err(format!(
                "refusal requires a documented code (1 failed, 2 usage, 3 refused, 4 partial), got {code}"
            ));
        }
        let combined = format!("{stdout}\n{stderr}");
        if !names.iter().any(|name| combined.contains(name)) {
            return Err(format!(
                "no error or gap names the affected content (one of {names:?}): \
                 stdout {stdout:?}, stderr {stderr:?}"
            ));
        }
        Ok(())
    })();
    if refusal.is_ok() {
        return HostileOutcome::Refused;
    }

    panic!(
        "neither allowed outcome holds:\n- emission: {}\n- refusal: {}",
        emission.unwrap_err(),
        refusal.unwrap_err()
    );
}

/// WP-00 T1, a declaration command that does not echo the declared text
/// (e.g. `handover`): accepted means exit 0 with safe streams — the emission
/// itself is judged at the read-back command; refused means a documented code
/// with safe streams and an error naming one of `names`. Both streams get the
/// full raw-control AND forged-line check against the actual hostile
/// `markers`, so a declaration command that echoes raw hostile input fails
/// here too. Panics otherwise.
pub fn assert_declaration_outcome(
    output: &std::process::Output,
    markers: &[&str],
    names: &[&str],
) -> HostileOutcome {
    if let Err(reason) = check_streams_safe(output, markers) {
        panic!("unsafe emission, which no outcome allows: {reason}");
    }
    let code = exit_code(output).unwrap_or_else(|reason| panic!("{reason}"));
    if code == 0 {
        return HostileOutcome::Emitted;
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        is_documented_refusal(code),
        "refusal requires a documented code (1 failed, 2 usage, 3 refused, 4 partial), got {code}"
    );
    assert!(
        names.iter().any(|name| combined.contains(name)),
        "no error names the affected content (one of {names:?}): {combined:?}"
    );
    HostileOutcome::Refused
}

/// WP-00 T1, the read-back command after a refusal: it still runs, with exit
/// 0 or 4 and safe streams.
pub fn assert_safe_output(output: &std::process::Output, forged: &[&str]) {
    if let Err(reason) = check_streams_safe(output, forged) {
        panic!("unsafe emission after a refusal: {reason}");
    }
    let code = exit_code(output).unwrap_or_else(|reason| panic!("{reason}"));
    assert!(
        code == 0 || code == 4,
        "read-back after a refusal exits 0 or 4, got {code}"
    );
}

/// WP-00 T1, the read-back command after a refusal, where the affected
/// session or section must still be listed with its previous content (no
/// silent removal).
pub fn assert_safe_listing(output: &std::process::Output, forged: &[&str], section: &str) {
    assert_safe_output(output, forged);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(section),
        "section {section:?} is no longer listed after the refusal (silent removal?): {stdout:?}"
    );
}

/// WP-00 T2 specific problem vocabulary. Generic words — "read", "size",
/// "warning", "gap", "could not" — are deliberately absent: they appear in
/// unrelated output and cannot describe the link/size/read problem of one
/// config file.
const PROBLEM_WORDS: &[&str] = &[
    "symlink",
    "link",
    "oversize",
    "too large",
    "exceed",
    "limit",
    "invalid",
    "unreadable",
    "not a regular",
    "regular file",
    "partial",
    "not read",
    "mib",
];

/// Words that mark a role value explicitly unknown because its config could
/// not be read. Ordinary renderings — "not set", "unset", "none" — are
/// deliberately absent: they also describe a legitimately role-less config
/// and must not satisfy the gap leg.
const UNKNOWN_ROLE_WORDS: &[&str] = &["unknown", "unavailable", "absent", "unreadable", "not read"];

/// WP-00 T2 gap evidence: the text names the config file AND describes the
/// link/size/read problem with specific vocabulary. When the text is a JSON
/// document the two may sit anywhere in it (pretty-printed JSON puts a gap's
/// `what` and `reason` on separate lines); otherwise they must share one
/// line, so an unrelated mention elsewhere does not count.
pub fn specific_problem_evidence(text: &str, config_file: &str) -> bool {
    let problem = |haystack: &str| {
        let haystack = haystack.to_lowercase();
        PROBLEM_WORDS.iter().any(|word| haystack.contains(word))
    };
    if serde_json::from_str::<serde_json::Value>(text).is_ok() {
        text.contains(config_file) && problem(text)
    } else {
        text.lines()
            .any(|line| line.contains(config_file) && problem(line))
    }
}

/// WP-00 T2 role evidence, tied to the affected config: when stdout is JSON,
/// the structured role field (`repo.role`, `workspace.role`, or top-level
/// `role`) is null or an explicitly unknown string; otherwise a line inside
/// the affected section (`role_section`, e.g. "## Workspace") — or naming the
/// config file itself — shows the role with specific unknown vocabulary.
/// An ordinary "- role: not set" elsewhere does not count.
pub fn role_unknown_evidence(stdout: &str, config_file: &str, role_section: Option<&str>) -> bool {
    let unknown_string = |value: &serde_json::Value| {
        value.as_str().is_some_and(|role| {
            let lower = role.to_lowercase();
            UNKNOWN_ROLE_WORDS.iter().any(|word| lower.contains(word))
        })
    };
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout) {
        return ["repo", "workspace"]
            .iter()
            .filter_map(|outer| value.get(outer).and_then(|object| object.get("role")))
            .chain(value.get("role"))
            .any(|role| role.is_null() || unknown_string(role));
    }
    let mut in_section = false;
    stdout.lines().any(|line| {
        if line.starts_with("## ") {
            in_section = role_section.is_some_and(|section| line.trim_end() == section);
            return false;
        }
        let lower = line.to_lowercase();
        let tied = in_section || line.contains(config_file);
        tied && lower.contains("role") && UNKNOWN_ROLE_WORDS.iter().any(|word| lower.contains(word))
    })
}

/// WP-00 finding T2 assertion. The canary content of a linked or oversize
/// config file never appears in what the command emitted; then exactly one
/// explicit outcome is allowed:
///
/// - a documented refusal/partial code (1 failed, 2 usage, 3 refused, 4
///   partial — never a signal, panic 101, reserved 75 or an undocumented
///   code) whose error names the config file AND describes the link, size or
///   read problem with specific vocabulary (generic "read" or "warning"
///   alone is insufficient); or
/// - exit 0 with specific gap evidence naming the config file AND role
///   evidence tied to the affected config — the structured role field when
///   stdout is JSON, else a role line in `role_section` (or naming the
///   config) with specific unknown vocabulary. A silent default fallback and
///   an ordinary "- role: not set" both fail.
pub fn assert_config_read_is_an_explicit_gap(
    output: &std::process::Output,
    canary: &str,
    config_file: &str,
    role_section: Option<&str>,
) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(canary) && !stderr.contains(canary),
        "content of a linked or oversize {config_file} contributed to the output; \\
         stdout: {stdout}, stderr: {stderr}"
    );
    let code = exit_code(output).unwrap_or_else(|reason| panic!("{reason}"));
    if code == 0 {
        assert!(
            specific_problem_evidence(&stdout, config_file),
            "exit 0 with no specific gap evidence naming {config_file} and its problem; \\
             stdout: {stdout}, stderr: {stderr}"
        );
        assert!(
            role_unknown_evidence(&stdout, config_file, role_section),
            "exit 0 but the role value is not shown explicitly unknown or absent, tied to \\
             {config_file} (silent default fallback?): stdout: {stdout}, stderr: {stderr}"
        );
    } else {
        assert!(
            is_documented_refusal(code),
            "undocumented exit code {code} (documented: 0 done, 1 failed, 2 usage, \
             3 refused, 4 partial; 75 reserved; signals and panic 101 disallowed)"
        );
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            specific_problem_evidence(&combined, config_file),
            "the error does not name {config_file} with its link, size or read problem \\
             in specific terms; stdout: {stdout}, stderr: {stderr}"
        );
    }
}

/// WP-00 finding T2 fixture: a YAML document of exactly `size` bytes — the
/// `head` (which must end with a newline), then one comment line of padding.
/// The evidence files were 2,100,264 and 2,100,252 bytes; the bound that
/// matters is the 1 MiB read limit at src/workspace/relationships.rs.
pub fn padded_yaml(head: &str, size: usize) -> String {
    assert!(head.ends_with('\n'), "head must end with a newline");
    let mut text = String::from(head);
    text.push_str("# ");
    let padding = size
        .checked_sub(text.len() + 1)
        .expect("size must fit the head and the padding");
    text.push_str(&"x".repeat(padding));
    text.push('\n');
    assert_eq!(text.len(), size);
    text
}
