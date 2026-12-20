//! Agent launch adapters: argv composition for known
//! agent CLIs. The composed launch prompt is the one delivery channel with a
//! guarantee — the agent cannot not-see its own argv — so under `toimija run`
//! the packet is in context by construction. Idle Codex launches carry it in
//! Codex's `developer_instructions` setting instead, which Codex adds to its
//! own instructions; no model request, protocol, IPC, or SDK is needed.
//!
//! Which harnesses are known, and how each takes the prompt, is data, not a
//! table here: harness.v1 profiles ([`crate::adapters::harness`]) resolve
//! delivery, merged built-in < global < repository. The launch-shape special
//! cases below (Codex's idle start, opencode's subcommand reading) stay named
//! code, keyed by the profile name.

use std::ffi::OsString;
use std::path::Path;

use crate::adapters::harness::{Harnesses, basename};

/// The literal that selects positional delivery in `agents:` configuration.
pub const POSITIONAL_PROMPT: &str = "positional";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptStyle {
    /// The prompt travels as the final positional argument (`codex exec`,
    /// `claude -p`).
    Positional,
    /// The prompt follows a literal flag, e.g. `--message <prompt>`.
    Flag(String),
}

impl PromptStyle {
    /// Parse an `agents:<name>.prompt` value. Validated at config load so a
    /// broken entry fails at the first command, not mid-launch.
    pub fn from_config(prompt: &str) -> Result<Self, String> {
        if prompt == POSITIONAL_PROMPT {
            return Ok(PromptStyle::Positional);
        }
        if prompt.starts_with('-') && prompt.len() > 1 {
            return Ok(PromptStyle::Flag(prompt.to_string()));
        }
        Err(format!(
            "prompt must be `{POSITIONAL_PROMPT}` or a flag like `--message`, got `{prompt}`"
        ))
    }
}

/// How an interactive Codex launch with no task starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexStart {
    /// It waits for the first task, the packet in `developer_instructions`.
    Idle,
    /// The user's own arguments set `developer_instructions`. Toimija's `-c`
    /// would come after theirs and replace it, so the packet goes in the
    /// first message instead, and their value stays.
    OwnInstructions,
}

/// An idle Codex TUI needs context, not a user message that starts a model turn.
/// Other agents retain their configured prompt delivery.
pub fn idle_codex(program: &str, rest: &[String], has_task: bool, harnesses: &Harnesses) -> bool {
    codex_start(program, rest, has_task, harnesses) == Some(CodexStart::Idle)
}

/// How a built-in Codex launch with no task starts; `None` for anything else,
/// which keeps its configured prompt delivery.
pub fn codex_start(
    program: &str,
    rest: &[String],
    has_task: bool,
    harnesses: &Harnesses,
) -> Option<CodexStart> {
    if basename(program) != "codex" || has_task || harnesses.declared_over_builtin("codex") {
        return None;
    }
    // Only interactive launches wait idle. A subcommand such as `codex exec`
    // or `codex resume` keeps its positional prompt.
    let mut start = CodexStart::Idle;
    let mut args = rest.iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" | "-h" | "--help" | "-V" | "--version" => return None,
            // `-i/--image` takes one or more files, as Codex's parser does: every
            // value up to the next flag is an image, not a subcommand.
            "-i" | "--image" => {
                args.next()?;
                while args.next_if(|value| !value.starts_with('-')).is_some() {}
            }
            "-c" | "--config" => {
                if sets_developer_instructions(args.next()?) {
                    start = CodexStart::OwnInstructions;
                }
            }
            // The value joined to the flag: `--config=k=v`, `-ck=v`, `-c=k=v`.
            value
                if value
                    .strip_prefix("--config=")
                    .or_else(|| value.strip_prefix("-c"))
                    .map(|rest| rest.strip_prefix('=').unwrap_or(rest))
                    .is_some_and(sets_developer_instructions) =>
            {
                start = CodexStart::OwnInstructions;
            }
            "-m"
            | "--model"
            | "-p"
            | "--profile"
            | "--local-provider"
            | "-s"
            | "--sandbox"
            | "-C"
            | "--cd"
            | "--add-dir"
            | "--enable"
            | "--disable"
            | "-a"
            | "--ask-for-approval"
            | "--remote"
            | "--remote-auth-token-env" => {
                args.next()?;
            }
            value if value.starts_with('-') => {}
            _ => return None,
        }
    }
    Some(start)
}

/// Whether a Codex `-c` value sets `developer_instructions`. Codex splits the
/// value at its first `=` and trims the key.
fn sets_developer_instructions(value: &str) -> bool {
    value
        .split_once('=')
        .is_some_and(|(key, _)| key.trim() == "developer_instructions")
}

pub fn launch_args(
    program: &str,
    rest: &[String],
    prompt: String,
    has_task: bool,
    harnesses: &Harnesses,
) -> anyhow::Result<Vec<String>> {
    if idle_codex(program, rest, has_task, harnesses) {
        // Codex adds `developer_instructions` to its own developer message
        // (skills, permissions, collaboration mode), checked against the
        // offline `codex debug prompt-input` of 0.161.0: the slot carries only
        // toimija's packet and briefing. It does replace a `developer_instructions`
        // set in the user's Codex config for this session; one set on the
        // command line keeps the launch from being idle (`CodexStart`).
        return Ok(vec![
            "-c".into(),
            format!("developer_instructions={}", toml_string(&prompt)?),
        ]);
    }
    let style = match harnesses
        .prompt_style(program)
        .unwrap_or(PromptStyle::Positional)
    {
        // `opencode run` has no `--prompt`: it takes its message as arguments.
        PromptStyle::Flag(_) if opencode_run(program, rest, harnesses) => PromptStyle::Positional,
        style => style,
    };
    Ok(match style {
        PromptStyle::Positional => vec![prompt],
        PromptStyle::Flag(flag) => vec![flag, prompt],
    })
}

/// Whether this process runs inside a toimija session: a nested `toimija
/// run`, started by an agent, inherits the handshake with `TOIMIJA_RUN=1`.
pub fn inside_session() -> bool {
    std::env::var_os("TOIMIJA_RUN").is_some_and(|value| value == "1")
}

/// The arguments before the prompt for one launch. A nested launch (inside
/// this session) is made headless where the harness's resolved profile
/// declares `launch.headless` flags — the built-in opencode profile declares
/// `run`, so `opencode run` opens no tab in the person's windows. Only the
/// bare launch changes: flags or a subcommand are the caller's choice. A
/// profile that declares no `headless` adds nothing, whatever its origin.
pub fn launch_rest(
    nested: bool,
    program: &str,
    rest: &[String],
    harnesses: &Harnesses,
) -> Vec<String> {
    if nested
        && rest.is_empty()
        && let Some(flags) = harnesses.headless_flags(program)
    {
        return flags;
    }
    rest.to_vec()
}

/// Whether a built-in opencode launch is `opencode run`: the first argument
/// that is neither a flag nor a flag's value names the subcommand, as
/// opencode reads it (2.2.5). This is an argv fact, not a preference: it
/// applies unless a repository declaration explicitly keeps its own style,
/// so a global copy of the shipped profile still produces argv `opencode
/// run` accepts (a positional message, not `--prompt`).
fn opencode_run(program: &str, rest: &[String], harnesses: &Harnesses) -> bool {
    if basename(program) != "opencode" || harnesses.declared_at_repository("opencode") {
        return false;
    }
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => return false,
            // opencode's top-level flags that take a value.
            "--server" | "--session" | "-s" | "--prompt" => {
                args.next();
            }
            flag if flag.starts_with('-') => {}
            subcommand => return subcommand == "run",
        }
    }
    false
}

/// Codex may execute tools in a pre-existing daemon rather than a descendant
/// of the wrapped CLI. Carry this run's handshake in thread configuration too.
/// Dotted keys preserve unrelated shell settings; no inheritance policy changes.
///
/// `set` can only add variables, and that daemon's environment may still hold
/// an earlier session's handshake. So each variable `run` removes from the
/// child (`cleared`) is set empty for the tools; toimija reads an empty
/// handshake value as unset.
pub fn shell_env_args(
    program: &str,
    env: &[(&str, OsString)],
    cleared: &[&str],
) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    if basename(program) == "codex" {
        for (key, value) in env {
            let value = value.to_str().ok_or_else(|| {
                anyhow::anyhow!("{key} is not UTF-8; cannot deliver the Codex session handshake")
            })?;
            args.push("-c".into());
            args.push(format!(
                "shell_environment_policy.set.{key}={}",
                toml_string(value)?
            ));
        }
        for key in cleared {
            args.push("-c".into());
            args.push(format!("shell_environment_policy.set.{key}=\"\""));
        }
    }
    Ok(args)
}

/// A `-c` value as a TOML basic string. JSON's string escapes are TOML's,
/// except that JSON leaves U+007F raw and TOML forbids it; Codex would then
/// take the whole value as a literal, quotes and escapes included.
fn toml_string(value: &str) -> serde_json::Result<String> {
    Ok(serde_json::to_string(value)?.replace('\u{7f}', "\\u007f"))
}

/// The heading of the launcher's alerts, the first block of a launch prompt.
pub const ALERT_HEADING: &str = "## Before anything else (from the launcher)";

/// Alerts are a few urgent lines, so they stay above the packet without
/// pushing it down; long background belongs in `--briefing`.
pub const ALERT_CAP_BYTES: usize = 1024;

/// The alerts that fit in [`ALERT_CAP_BYTES`] in total, the last one cut at a
/// character boundary, and how many bytes did not fit. The alerts kept are a
/// prefix of those sent: after the first cut nothing more is kept, so a later
/// alert never fills the bytes an earlier one could not.
pub fn cap_alerts(alerts: &[String]) -> (Vec<String>, usize) {
    let mut room = ALERT_CAP_BYTES;
    let mut kept = Vec::new();
    let mut cut = 0;
    for alert in alerts {
        if alert.len() <= room {
            room -= alert.len();
            kept.push(alert.clone());
            continue;
        }
        let mut end = room;
        while !alert.is_char_boundary(end) {
            end -= 1;
        }
        if end > 0 {
            kept.push(alert[..end].to_string());
        }
        cut += alert.len() - end;
        room = 0;
    }
    (kept, cut)
}

/// Put the alerts in front of a composed prompt, each with its own text, so
/// the agent reads them before the contract, the packet, the task and the
/// briefing. A prompt with no alerts is left as it is.
pub fn prepend_alerts(prompt: &mut String, alerts: &[String], cut: usize) {
    if alerts.is_empty() && cut == 0 {
        return;
    }
    let mut block = format!("{ALERT_HEADING}\n");
    for alert in alerts {
        block.push_str(alert.trim_end());
        block.push('\n');
    }
    if cut > 0 {
        block.push_str(&format!(
            "(toimija truncated the alerts: {cut} bytes over the {ALERT_CAP_BYTES}-byte cap \
             are not shown)\n"
        ));
    }
    block.push('\n');
    prompt.insert_str(0, &block);
}

/// Compose the launch prompt for a known or configured agent: contract
/// framing, the packet inlined (already rendered at the session budget), how
/// to see the state again, then the human's task. `None` for agents without
/// a resolved delivery style.
pub fn compose_launch_prompt(
    program: &str,
    packet_markdown: &str,
    task: Option<&str>,
    harnesses: &Harnesses,
) -> Option<String> {
    harnesses.prompt_style(program)?;
    let mut prompt = String::new();
    prompt.push_str(
        "Your toimija session packet is below. It is your workset contract: work from it, \
         and declare any expansion (`toimija intent \"<why>\" --scope <path>`) before \
         reading outside it. Use its Git facts, Read first list and validation plan directly; \
         do not repeat discovery unless a fact is missing, stale or contradicted. \
         Read the named files to answer the task's remaining questions.\n",
    );
    prompt.push_str(
        "The packet is the state at launch. For the state now (after HEAD, branch, index, \
         or unfamiliar worktree changes; your own expected source edits need none), run \
         `toimija enter` again.\n\n",
    );
    prompt.push_str(packet_markdown.trim_end());
    prompt.push('\n');
    if let Some(task) = task {
        prompt.push_str(&format!("\nTask: {task}\n"));
    }
    Some(prompt)
}

/// Compose the launch prompt for a session outside any Git repository:
/// no packet to inline, and the agent is told so rather than left to
/// look for one. `None` for agents without a resolved delivery style.
pub fn compose_outside_prompt(
    program: &str,
    folder: &Path,
    workspace_packet: Option<&str>,
    task: Option<&str>,
    harnesses: &Harnesses,
) -> Option<String> {
    harnesses.prompt_style(program)?;
    if let Some(packet) = workspace_packet {
        // A workspace: the packet stands where a repository's would, and
        // says what it does not hold.
        let mut prompt = format!(
            "You are in a toimija session in a workspace, a folder that holds repositories \
             ({}). It is not a Git repository, so the packet below is the workspace's: its \
             repositories, their branches, and their works (branches) with an open session \
             or a handover, read from files. Use these facts instead of repeating discovery. When work is assigned, \
             declare why you are here and what you will touch (`toimija intent \"<why>\" \
             --scope <path>`); `toimija sessions --outside-repos` lists you. With no concrete \
             task, acknowledge and wait. Once a repository is selected, run `toimija enter` \
             inside it once and use that workset. `toimija enter` here prints this packet \
             afresh.\n\n{packet}",
            folder.display()
        );
        if let Some(task) = task {
            prompt.push_str(&format!("\nTask: {task}\n"));
        }
        return Some(prompt);
    }
    let mut prompt = format!(
        "You are in a toimija session outside any Git repository ({}). There is no \
         session packet: toimija compiles Git context, and this folder has none. \
         When work is assigned, declare why you are here and what you will touch \
         (`toimija intent \"<why>\" --scope <path>`); `toimija sessions --outside-repos` \
         lists you. With no concrete task, acknowledge and wait instead of running \
         discovery or bookkeeping tools. Once a repository is selected, run `toimija enter` \
         inside it once and use that workset instead of scanning the workspace.\n",
        folder.display()
    );
    if let Some(task) = task {
        prompt.push_str(&format!("\nTask: {task}\n"));
    }
    Some(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Built-in profiles only, no discovery: hermetic.
    fn no_config() -> Harnesses {
        Harnesses::builtin()
    }

    /// Built-in profiles plus repository-level prompt declarations, as the
    /// legacy `agents:` table produces them.
    fn config(entries: &[(&str, &str)]) -> Harnesses {
        Harnesses::with_repository(entries)
    }

    fn is_known_agent(program: &str, harnesses: &Harnesses) -> bool {
        harnesses.prompt_style(program).is_some()
    }

    #[test]
    fn known_agents_match_by_basename_only() {
        assert!(is_known_agent("claude", &no_config()));
        assert!(is_known_agent("/usr/local/bin/codex", &no_config()));
        assert!(is_known_agent("gemini", &no_config()));
        assert_eq!(
            no_config().prompt_style("/opt/homebrew/bin/pi"),
            Some(PromptStyle::Positional)
        );
        assert_eq!(
            no_config().prompt_style("opencode"),
            Some(PromptStyle::Flag("--prompt".into()))
        );
        assert!(!is_known_agent("pip", &no_config()));
        assert!(!is_known_agent("sh", &no_config()));
        assert!(!is_known_agent("/usr/bin/claudette", &no_config()));
    }

    #[test]
    fn idle_delivery_preserves_explicit_agent_configuration() {
        let prompt = "context".to_string();
        assert_eq!(
            launch_args(
                "/not-installed/codex",
                &["exec".into()],
                prompt.clone(),
                false,
                &no_config()
            )
            .unwrap(),
            vec!["context"]
        );
        assert!(!idle_codex("codex", &["exec".into()], false, &no_config()));
        assert!(!idle_codex(
            "codex",
            &["resume".into()],
            false,
            &no_config()
        ));
        assert!(!idle_codex(
            "codex",
            &["--help".into()],
            false,
            &no_config()
        ));
        assert!(idle_codex(
            "codex",
            &["-p".into(), "exec".into(), "--no-alt-screen".into()],
            false,
            &no_config()
        ));
        assert_eq!(
            launch_args("codex", &[], prompt.clone(), true, &no_config()).unwrap(),
            vec!["context"]
        );
        assert_eq!(
            launch_args("claude", &[], prompt.clone(), false, &no_config()).unwrap(),
            vec!["context"]
        );
        assert_eq!(
            launch_args(
                "codex",
                &[],
                prompt,
                false,
                &config(&[("codex", "--message")])
            )
            .unwrap(),
            vec!["--message", "context"]
        );
    }

    #[test]
    fn idle_codex_gets_only_the_prompt_and_starts_no_renderer() {
        // A program that does not exist proves nothing is spawned to build
        // the arguments: the slot is filled from the prompt alone.
        assert_eq!(
            launch_args(
                "/not-installed/codex",
                &[],
                "packet\nbriefing".into(),
                false,
                &no_config()
            )
            .unwrap(),
            vec!["-c", "developer_instructions=\"packet\\nbriefing\""]
        );
    }

    #[test]
    fn a_users_own_developer_instructions_keep_the_packet_out_of_that_slot() {
        // Toimija's `-c` would come after the user's and replace it. So a launch
        // that sets the slot itself is not an idle one: its value stays, and
        // the packet travels as the first message, in every form Codex reads.
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        for own in [
            args(&["-c", "developer_instructions=\"mine\""]),
            args(&["--config", "developer_instructions=mine"]),
            args(&["--config=developer_instructions=mine"]),
            args(&["-cdeveloper_instructions=mine"]),
            args(&["-m", "o3", "-c", " developer_instructions = 'mine'"]),
        ] {
            assert!(!idle_codex("codex", &own, false, &no_config()), "{own:?}");
            assert_eq!(
                launch_args("codex", &own, "packet".into(), false, &no_config()).unwrap(),
                vec!["packet"],
                "{own:?}"
            );
        }
        // Other settings, and a key that only starts the same way, stay idle.
        for other in [
            args(&["-c", "model=o3"]),
            args(&["-c", "developer_instructions_file=x"]),
            args(&["--config=model=o3"]),
        ] {
            assert!(
                idle_codex("codex", &other, false, &no_config()),
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_cut_alert_leaves_no_room_for_a_later_one() {
        // The second alert cannot fit one character of `€` (3 bytes) in the
        // byte left, so it is cut whole; the third must not take that byte.
        // The alerts kept are always a prefix of what the launcher sent.
        let alerts = vec![
            "A".repeat(ALERT_CAP_BYTES - 1),
            "€€ second".into(),
            "X third".into(),
        ];
        let (kept, cut) = cap_alerts(&alerts);
        assert_eq!(kept, vec!["A".repeat(ALERT_CAP_BYTES - 1)]);
        assert_eq!(cut, "€€ second".len() + "X third".len());
    }

    #[test]
    fn values_are_toml_strings_even_with_a_delete_character() {
        // TOML forbids a raw U+007F in a basic string, and Codex takes a `-c`
        // value that fails to parse as a literal: the agent would get the
        // quotes and escapes verbatim. JSON leaves U+007F raw.
        let value = "a\u{7f}b \"q\" \\ \n";
        let args = launch_args("codex", &[], value.into(), false, &no_config()).unwrap();
        let encoded = args[1].strip_prefix("developer_instructions=").unwrap();
        assert!(!encoded.contains('\u{7f}'), "{encoded:?}");
        assert!(encoded.contains("\\u007f"), "{encoded:?}");
        assert_eq!(serde_json::from_str::<String>(encoded).unwrap(), value);
        let env = [("TOIMIJA_REPO_ROOT", OsString::from(value))];
        let set = shell_env_args("codex", &env, &[]).unwrap();
        assert!(!set[1].contains('\u{7f}'), "{:?}", set[1]);
    }

    #[test]
    fn images_take_every_value_up_to_the_next_flag() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(idle_codex(
            "codex",
            &args(&["-i", "a.png", "b.png", "--no-alt-screen"]),
            false,
            &no_config()
        ));
        assert!(idle_codex(
            "codex",
            &args(&["--image", "a.png", "-m", "o3"]),
            false,
            &no_config()
        ));
        assert!(!idle_codex("codex", &args(&["-i"]), false, &no_config()));
        assert!(!idle_codex(
            "codex",
            &args(&["-m", "o3", "exec"]),
            false,
            &no_config()
        ));
    }

    #[test]
    fn codex_carries_dynamic_handshake_without_changing_environment_policy() {
        let value = "/tmp/session with \"quotes\"/back\\slash\nand-newline";
        let env = [("TOIMIJA_REPO_ROOT", OsString::from(value))];
        let args = shell_env_args("/tools/codex", &env, &[]).unwrap();
        assert_eq!(args[0], "-c");
        let encoded = args[1]
            .strip_prefix("shell_environment_policy.set.TOIMIJA_REPO_ROOT=")
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(encoded).unwrap(), value);
        assert!(shell_env_args("claude", &env, &["X"]).unwrap().is_empty());
        assert!(
            shell_env_args("codex-wrapper", &env, &["X"])
                .unwrap()
                .is_empty()
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let invalid = [("TOIMIJA_REPO_ROOT", OsString::from_vec(vec![0xff]))];
            assert!(shell_env_args("codex", &invalid, &[]).is_err());
        }
    }

    /// opencode takes an initial prompt three ways (2.2.5): the TUI
    /// (`opencode [<directory>]`) and `opencode mini` after `--prompt`, and
    /// `opencode run [<message...>]` as its message, with no `--prompt` at
    /// all. A flag's value is never read as the subcommand.
    #[test]
    fn opencode_run_gets_the_prompt_as_its_message() {
        let args = |rest: &[&str]| {
            let rest: Vec<String> = rest.iter().map(|arg| arg.to_string()).collect();
            launch_args("opencode", &rest, "packet".into(), false, &no_config()).unwrap()
        };
        let flag = vec!["--prompt".to_string(), "packet".to_string()];
        let message = vec!["packet".to_string()];
        assert_eq!(args(&[]), flag);
        assert_eq!(args(&["."]), flag);
        assert_eq!(args(&["mini"]), flag);
        assert_eq!(args(&["run"]), message);
        assert_eq!(args(&["--print-logs", "run", "--model", "a/b"]), message);
        assert_eq!(args(&["--session", "run"]), flag);
        assert_eq!(args(&["-s", "run", "mini"]), flag);
        // After `--`, `run` is the folder to start in.
        assert_eq!(args(&["--", "run"]), flag);
        // A configured style still wins, whatever the subcommand.
        let configured = config(&[("opencode", "--prompt")]);
        assert_eq!(
            launch_args(
                "opencode",
                &["run".into()],
                "packet".into(),
                false,
                &configured
            )
            .unwrap(),
            flag
        );
    }

    /// A nested launch (an agent starting an agent) is headless for a bare
    /// opencode: `opencode run` opens no tab in the person's windows. A
    /// person's own launch, a chosen mode, or a configured style is left be.
    #[test]
    fn a_nested_opencode_launch_is_headless() {
        let rest: Vec<String> = Vec::new();
        assert_eq!(
            launch_rest(true, "opencode", &rest, &no_config()),
            vec!["run".to_string()]
        );
        // The prompt then travels as `opencode run`'s message.
        assert_eq!(
            launch_args(
                "opencode",
                &launch_rest(true, "opencode", &rest, &no_config()),
                "packet".into(),
                false,
                &no_config()
            )
            .unwrap(),
            vec!["packet".to_string()]
        );
        assert!(launch_rest(false, "opencode", &rest, &no_config()).is_empty());
        let flags = vec!["--model".to_string(), "a/b".to_string()];
        assert_eq!(launch_rest(true, "opencode", &flags, &no_config()), flags);
        assert_eq!(
            launch_rest(
                true,
                "opencode",
                &rest,
                &config(&[("opencode", "positional")])
            ),
            rest
        );
        assert!(launch_rest(true, "claude", &rest, &no_config()).is_empty());
    }

    #[test]
    fn configured_agents_extend_and_override_the_builtin_table() {
        let configured = config(&[("aider", "--message"), ("opencode", "positional")]);
        assert_eq!(
            configured.prompt_style("aider"),
            Some(PromptStyle::Flag("--message".into()))
        );
        assert_eq!(
            configured.prompt_style("/opt/opencode/bin/opencode"),
            Some(PromptStyle::Positional)
        );
        // Configuration wins over a built-in, by basename.
        let overridden = config(&[("claude", "--print")]);
        assert_eq!(
            overridden.prompt_style("claude"),
            Some(PromptStyle::Flag("--print".into()))
        );
        // Unconfigured programs are still unknown.
        assert_eq!(no_config().prompt_style("aider"), None);
    }

    #[test]
    fn prompt_style_config_values_are_validated() {
        assert_eq!(
            PromptStyle::from_config("positional"),
            Ok(PromptStyle::Positional)
        );
        assert_eq!(
            PromptStyle::from_config("-p"),
            Ok(PromptStyle::Flag("-p".into()))
        );
        assert_eq!(
            PromptStyle::from_config("--message"),
            Ok(PromptStyle::Flag("--message".into()))
        );
        for bad in ["", "-", "message", "positional-extra"] {
            assert!(PromptStyle::from_config(bad).is_err(), "{bad} passed");
        }
    }

    #[test]
    fn composed_prompt_carries_contract_packet_and_task() {
        let prompt = compose_launch_prompt(
            "codex",
            "# Toimija Context\n\nbody\n",
            Some("fix the redirect"),
            &no_config(),
        )
        .unwrap();
        assert!(prompt.starts_with("Your toimija session packet is below."));
        assert!(prompt.contains("workset contract"));
        // It names the packet's sections as the packet names them.
        assert!(prompt.contains("Use its Git facts, Read first list and validation plan directly"));
        assert!(
            prompt.contains(
                "do not repeat discovery unless a fact is missing, stale or contradicted"
            )
        );
        assert!(prompt.contains("your own expected source edits need none"));
        // The packet is worked out when asked for: no file to re-read, and
        // nothing to verify.
        assert!(prompt.contains("run `toimija enter` again"));
        assert!(!prompt.contains("current.md"), "{prompt}");
        assert!(!prompt.contains("toimija verify"), "{prompt}");
        assert!(prompt.contains("# Toimija Context"));
        assert!(prompt.ends_with("Task: fix the redirect\n"));
    }

    /// vessa recognises a launch prompt by its fixed opening, inside a
    /// repository, outside one and in a workspace: all three stay word for
    /// word, as vessa's own test pins them.
    #[test]
    fn the_launch_prompts_open_as_vessa_recognises_them() {
        let inside = compose_launch_prompt("claude", "packet", None, &no_config()).unwrap();
        assert!(
            inside
                .starts_with("Your toimija session packet is below. It is your workset contract:")
        );
        let outside =
            compose_outside_prompt("claude", Path::new("/p"), None, None, &no_config()).unwrap();
        assert!(outside.starts_with("You are in a toimija session outside any Git repository ("));
        let workspace = compose_outside_prompt(
            "claude",
            Path::new("/p"),
            Some("# Toimija Workspace"),
            None,
            &no_config(),
        )
        .unwrap();
        assert!(
            workspace.starts_with(
                "You are in a toimija session in a workspace, a folder that holds repositories ("
            ),
            "{workspace}"
        );
    }

    #[test]
    fn task_section_is_omitted_when_absent_and_unknown_agents_get_none() {
        let prompt = compose_launch_prompt("claude", "packet", None, &no_config()).unwrap();
        assert!(!prompt.contains("Task:"));
        assert!(compose_launch_prompt("bash", "packet", None, &no_config()).is_none());
        // A configured agent composes the same prompt; only the argv shape
        // differs (resolved in workers::prepare, not here).
        let configured = config(&[("aider", "--message")]);
        assert!(compose_launch_prompt("aider", "packet", None, &configured).is_some());
    }

    #[test]
    fn outside_prompt_defers_discovery_until_there_is_work() {
        let prompt =
            compose_outside_prompt("codex", Path::new("/projects"), None, None, &no_config())
                .unwrap();
        assert!(prompt.contains("With no concrete task, acknowledge and wait"));
        assert!(prompt.contains("toimija intent"));
        assert!(prompt.contains("Once a repository is selected"));
        assert!(!prompt.contains("Task:"));
    }

    #[test]
    fn a_repository_profiles_headless_flags_are_honoured_when_nested() {
        use crate::adapters::harness::Origin;
        let harnesses = Harnesses::with_profile(
            "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: positional\n  headless: [-p]\n",
            Origin::Repository,
        );
        let rest: Vec<String> = Vec::new();
        assert_eq!(
            launch_rest(true, "vibe", &rest, &harnesses),
            vec!["-p".to_string()]
        );
        // A profile that declares no headless adds nothing, at any origin.
        let plain = Harnesses::with_profile(
            "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: positional\n",
            Origin::Repository,
        );
        assert!(launch_rest(true, "vibe", &rest, &plain).is_empty());
    }

    #[test]
    fn a_global_codex_profile_disables_the_built_in_idle_delivery() {
        use crate::adapters::harness::Origin;
        let harnesses = Harnesses::with_profile(
            "schema: harness.v1\nname: codex\nlaunch:\n  prompt: --message\n",
            Origin::Global,
        );
        // The person taught toimija codex: the built-in idle assumption no
        // longer applies, and the declared prompt style wins even with no
        // task, so the user's own developer_instructions is never replaced.
        assert!(!idle_codex("codex", &[], false, &harnesses));
        assert_eq!(
            launch_args("codex", &[], "packet".into(), false, &harnesses).unwrap(),
            vec!["--message".to_string(), "packet".to_string()]
        );
    }

    #[test]
    fn a_global_copy_of_the_opencode_profile_keeps_run_positional() {
        use crate::adapters::harness::Origin;
        // A global copy of the shipped profile: prompt --prompt, headless run.
        let harnesses = Harnesses::with_profile(
            "schema: harness.v1\nname: opencode\nlaunch:\n  prompt: --prompt\n  headless: [run]\n",
            Origin::Global,
        );
        let rest = launch_rest(true, "opencode", &[], &harnesses);
        assert_eq!(rest, vec!["run".to_string()]);
        // `opencode run` takes its message positionally, whatever declared
        // the profile: the subcommand reading is an argv fact.
        assert_eq!(
            launch_args("opencode", &rest, "packet".into(), false, &harnesses).unwrap(),
            vec!["packet".to_string()]
        );
    }
}
