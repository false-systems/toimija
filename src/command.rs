use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use tracing::debug;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn stdout_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.stdout)
    }

    pub fn stderr_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.stderr)
    }
}

pub trait CommandRunner {
    fn run(&self, cwd: &Path, program: &str, args: &[&str]) -> std::io::Result<CommandOutput>;

    fn run_with_env(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        env: &[(&str, &OsStr)],
    ) -> std::io::Result<CommandOutput> {
        if env.is_empty() {
            self.run(cwd, program, args)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "command runner does not support environment assignments",
            ))
        }
    }

    /// Run with `input` on standard input. A runner that cannot feed a
    /// process says so; no caller assumes it can.
    fn run_with_stdin(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        input: &[u8],
    ) -> std::io::Result<CommandOutput> {
        let _ = (cwd, program, args, input);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "command runner does not support standard input",
        ))
    }
}

/// Git resolves the repository from these environment variables *before* it
/// consults the process working directory, so an inherited value (leaked from a
/// git hook, a wrapping process, or an exported shell var) silently overrides
/// the `cwd` we pin — Toimija would then compile a packet for the wrong worktree
/// (wrong branch, wrong index, even a phantom in-progress merge). We strip them
/// so `cwd` is the sole source of truth. Identity/auth/config vars
/// (`GIT_AUTHOR_*`, `GIT_SSH`, `GIT_CONFIG*`) are left alone — they don't
/// relocate the repo, and callers may legitimately rely on them.
const GIT_LOCATION_ENV: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// A partial clone must never fetch while Toimija reads: a missing object
/// is a gap, not a reason to reach the network.
fn forbid_lazy_fetch(command: &mut Command) {
    command.env("GIT_NO_LAZY_FETCH", "1");
}

/// Remove the repo-locating git env vars from `command` so repository discovery
/// falls back to the working directory we set. See [`GIT_LOCATION_ENV`].
pub(crate) fn scrub_git_location_env(command: &mut Command) {
    for key in GIT_LOCATION_ENV {
        command.env_remove(key);
    }
}

/// A `git` pinned to `cwd`, for a caller that needs a [`Command`] of its own
/// rather than the runner. The repo-locating variables it would inherit are
/// removed, as the runner removes them.
pub(crate) fn git_command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(cwd);
    scrub_git_location_env(&mut command);
    command
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessCommandRunner;

impl CommandRunner for ProcessCommandRunner {
    fn run(&self, cwd: &Path, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
        self.run_with_env(cwd, program, args, &[])
    }

    fn run_with_env(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        env: &[(&str, &OsStr)],
    ) -> std::io::Result<CommandOutput> {
        let started = Instant::now();
        debug!(
            event = "toimija.git.command.start",
            command = program,
            args = ?args,
            cwd = %cwd.display()
        );
        let mut command = Command::new(program);
        command.args(args).current_dir(cwd);
        scrub_git_location_env(&mut command);
        forbid_lazy_fetch(&mut command);
        command.envs(env.iter().copied());
        let output = command.output()?;
        let status = output.status.code().unwrap_or(-1);
        debug!(
            event = "toimija.git.command.finish",
            command = program,
            args = ?args,
            cwd = %cwd.display(),
            exit_status = status,
            duration_ms = started.elapsed().as_millis() as u64,
            stdout_bytes = output.stdout.len(),
            stderr_bytes = output.stderr.len()
        );
        Ok(CommandOutput {
            status,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn run_with_stdin(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        input: &[u8],
    ) -> std::io::Result<CommandOutput> {
        use std::io::Write as _;
        use std::process::Stdio;

        let started = Instant::now();
        debug!(
            event = "toimija.git.command.start",
            command = program,
            args = ?args,
            cwd = %cwd.display()
        );
        let mut command = Command::new(program);
        command.args(args).current_dir(cwd);
        scrub_git_location_env(&mut command);
        forbid_lazy_fetch(&mut command);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        // Write in a thread while `wait_with_output` drains stdout: writing
        // the whole input first deadlocks once the child fills the pipe with
        // output before it has read all of its input.
        let input = input.to_vec();
        let writer = child.stdin.take().map(|mut stdin| {
            std::thread::spawn(move || {
                let written = stdin.write_all(&input);
                drop(stdin);
                written
            })
        });
        let output = child.wait_with_output()?;
        if let Some(writer) = writer {
            match writer.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) if !output.status.success() => {
                    // The child stopped reading; its status and stderr say why.
                    debug!(event = "toimija.command.stdin.early", error = %error);
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    return Err(std::io::Error::other("the stdin writer thread panicked"));
                }
            }
        }
        let status = output.status.code().unwrap_or(-1);
        debug!(
            event = "toimija.git.command.finish",
            command = program,
            args = ?args,
            cwd = %cwd.display(),
            exit_status = status,
            duration_ms = started.elapsed().as_millis() as u64,
            stdout_bytes = output.stdout.len(),
            stderr_bytes = output.stderr.len()
        );
        Ok(CommandOutput {
            status,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Map a bounded-runner failure into the runner's `io::Error` (WP-08B
/// TOI-004, issue #328): a missing program is `NotFound`, and a child
/// killed at the deadline or over the output cap is said with its reason —
/// callers already turn an `Err` into a said warning.
fn tool_failed(failed: crate::graph::ToolFailed) -> std::io::Error {
    match failed {
        crate::graph::ToolFailed::NotFound => {
            std::io::Error::new(std::io::ErrorKind::NotFound, "the program was not found")
        }
        crate::graph::ToolFailed::Said(reason) => std::io::Error::other(reason),
    }
}

/// Log the finish event and map the bounded outcome into the runner's
/// `io::Result`, so both spawning methods say the same thing (issue #328).
fn finished(
    started: Instant,
    program: &str,
    args: &[&str],
    cwd: &Path,
    asked: Result<std::process::Output, crate::graph::ToolFailed>,
) -> std::io::Result<CommandOutput> {
    match asked {
        Ok(output) => {
            let status = output.status.code().unwrap_or(-1);
            debug!(
                event = "toimija.git.command.finish",
                command = program,
                args = ?args,
                cwd = %cwd.display(),
                exit_status = status,
                duration_ms = started.elapsed().as_millis() as u64,
                stdout_bytes = output.stdout.len(),
                stderr_bytes = output.stderr.len()
            );
            Ok(CommandOutput {
                status,
                stdout: output.stdout,
                stderr: output.stderr,
            })
        }
        Err(failed) => {
            let error = tool_failed(failed);
            debug!(
                event = "toimija.git.command.finish",
                command = program,
                args = ?args,
                cwd = %cwd.display(),
                error = %error,
                duration_ms = started.elapsed().as_millis() as u64
            );
            Err(error)
        }
    }
}

/// The runner for the side pane's tool children (WP-08B TOI-004, issue
/// #328): every child it spawns goes through the ratified bounded runner
/// with the ratified constants — killed and reaped at the deadline or over
/// the output cap, and the failure said. The shared [`ProcessCommandRunner`]
/// stays unbounded by decision: one-shot commands (`enter`, `graph`,
/// `side --once`) must read large outputs whole — a working tree whose
/// `git status --untracked-files=all` exceeds 1 MiB made `enter` fail
/// outright when the bound was applied to the shared runner (review round
/// 1, blocking; reproduced on a 17 000-file tree). The bound belongs to
/// the side-pane class, so it lives on this runner, which only the live
/// pane's paths use.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BoundedCommandRunner;

impl CommandRunner for BoundedCommandRunner {
    fn run(&self, cwd: &Path, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
        self.run_with_env(cwd, program, args, &[])
    }

    fn run_with_env(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        env: &[(&str, &OsStr)],
    ) -> std::io::Result<CommandOutput> {
        self.run_bounded(
            cwd,
            program,
            args,
            env,
            crate::graph::TOOL_DEADLINE,
            crate::graph::TOOL_OUTPUT_CAP,
        )
    }

    fn run_with_stdin(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        input: &[u8],
    ) -> std::io::Result<CommandOutput> {
        self.run_stdin_bounded(
            cwd,
            program,
            args,
            input,
            crate::graph::TOOL_DEADLINE,
            crate::graph::TOOL_OUTPUT_CAP,
        )
    }
}

impl BoundedCommandRunner {
    /// [`CommandRunner::run_with_env`] with the bounds passed in, so a test
    /// can ask for small ones.
    fn run_bounded(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        env: &[(&str, &OsStr)],
        deadline: std::time::Duration,
        cap: usize,
    ) -> std::io::Result<CommandOutput> {
        let started = Instant::now();
        debug!(
            event = "toimija.git.command.start",
            command = program,
            args = ?args,
            cwd = %cwd.display()
        );
        let mut command = Command::new(program);
        command.args(args).current_dir(cwd);
        scrub_git_location_env(&mut command);
        forbid_lazy_fetch(&mut command);
        command.envs(env.iter().copied());
        finished(
            started,
            program,
            args,
            cwd,
            crate::graph::bounded_tool_output(&mut command, deadline, cap),
        )
    }

    /// [`CommandRunner::run_with_stdin`] with the bounds passed in, so a
    /// test can ask for small ones.
    fn run_stdin_bounded(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        input: &[u8],
        deadline: std::time::Duration,
        cap: usize,
    ) -> std::io::Result<CommandOutput> {
        let started = Instant::now();
        debug!(
            event = "toimija.git.command.start",
            command = program,
            args = ?args,
            cwd = %cwd.display()
        );
        let mut command = Command::new(program);
        command.args(args).current_dir(cwd);
        scrub_git_location_env(&mut command);
        forbid_lazy_fetch(&mut command);
        finished(
            started,
            program,
            args,
            cwd,
            crate::graph::bounded_tool_input(&mut command, deadline, cap, input),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsStr;

    #[test]
    fn scrub_marks_every_repo_location_var_for_removal() {
        // `env_remove` records the key with a `None` value in the command's env
        // mutations, which `get_envs` reports without touching the real process
        // environment — so this stays hermetic and race-free under parallel tests.
        let mut command = Command::new("git");
        scrub_git_location_env(&mut command);

        let mutations: HashMap<&OsStr, Option<&OsStr>> = command.get_envs().collect();
        for key in GIT_LOCATION_ENV {
            assert_eq!(
                mutations.get(OsStr::new(key)),
                Some(&None),
                "{key} should be removed so cwd wins repository discovery"
            );
        }
    }

    #[test]
    fn lazy_fetch_is_forbidden_for_every_git_command() {
        let mut command = Command::new("git");
        forbid_lazy_fetch(&mut command);
        let mutations: HashMap<&OsStr, Option<&OsStr>> = command.get_envs().collect();
        assert_eq!(
            mutations.get(OsStr::new("GIT_NO_LAZY_FETCH")),
            Some(&Some(OsStr::new("1")))
        );
    }

    #[cfg(unix)]
    #[test]
    fn runner_preserves_invalid_utf8_until_text_is_requested() {
        let output = ProcessCommandRunner
            .run(Path::new("."), "sh", &["-c", "printf '\\377'"])
            .unwrap();

        assert_eq!(output.stdout, vec![0xff]);
        assert_eq!(output.stdout_lossy(), "�");
    }

    /// More input than a pipe holds, echoed as more output than a pipe holds:
    /// writing stdin to completion before reading stdout would deadlock.
    #[cfg(unix)]
    #[test]
    fn stdin_is_written_while_stdout_is_drained() {
        let input = vec![b'x'; 1024 * 1024];
        let expected = input.clone();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let output =
                ProcessCommandRunner.run_with_stdin(Path::new("."), "sh", &["-c", "cat"], &input);
            let _ = sent.send(output);
        });
        let output = received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("run_with_stdin did not finish: stdin and stdout deadlocked")
            .unwrap();
        assert_eq!(output.status, 0);
        assert_eq!(output.stdout.len(), expected.len());
        assert_eq!(output.stdout, expected);
    }

    /// WP-08B TOI-004 (issue #328): the side-pane runner bounds every child
    /// it spawns — the git children of the side-pane refresh among them.
    /// Each bound removed, its assertion goes red.
    #[cfg(unix)]
    #[test]
    fn a_child_is_bounded_by_deadline_and_output_cap() {
        // A fast child: its output and exit status come back whole.
        let output = BoundedCommandRunner
            .run_bounded(
                Path::new("."),
                "sh",
                &["-c", "printf hi; exit 3"],
                &[],
                std::time::Duration::from_secs(5),
                1 << 20,
            )
            .expect("a fast child answers");
        assert_eq!(output.status, 3);
        assert_eq!(output.stdout, b"hi");

        // Past the deadline: killed, reaped, and said with the reason — and
        // the call itself returns promptly, which is what reap means here.
        let started = Instant::now();
        let error = BoundedCommandRunner
            .run_bounded(
                Path::new("."),
                "sh",
                &["-c", "sleep 30"],
                &[],
                std::time::Duration::from_millis(1500),
                1 << 20,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("did not answer within 1s"),
            "{error}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "a killed child is reaped, not joined forever"
        );

        // Over the output cap: killed and said.
        let error = BoundedCommandRunner
            .run_bounded(
                Path::new("."),
                "sh",
                &["-c", "yes x | head -c 100000"],
                &[],
                std::time::Duration::from_secs(5),
                1024,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("over the 1024 byte bound"),
            "{error}"
        );

        // A missing program is distinguished from a failed one.
        let error = BoundedCommandRunner
            .run_bounded(
                Path::new("."),
                "/nonexistent-toimija-test-tool",
                &[],
                &[],
                std::time::Duration::from_secs(5),
                1 << 20,
            )
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    /// The stdin-feeding method is bounded too (issue #328): a child that
    /// The stdin-feeding method is bounded too (issue #328): a child that
    /// never reads its input and never exits is killed at the deadline and
    /// said, where an unbounded `wait_with_output` waited forever.
    #[cfg(unix)]
    #[test]
    fn a_stdin_child_is_bounded_by_the_deadline() {
        let started = Instant::now();
        let error = BoundedCommandRunner
            .run_stdin_bounded(
                Path::new("."),
                "sh",
                &["-c", "sleep 30"],
                b"input\n",
                std::time::Duration::from_millis(1500),
                1 << 20,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("did not answer within 1s"),
            "{error}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "a killed child is reaped, not joined forever"
        );
    }

    /// The bounded stdin path still feeds input while the output drains:
    /// more input than a pipe holds, echoed as more output than a pipe
    /// holds, under the ratified constants (review round 1, look — the
    /// writer is awaited within the deadline like the readers).
    #[cfg(unix)]
    #[test]
    fn bounded_stdin_is_written_while_stdout_is_drained() {
        // Under the 1 MiB cap, but far more than a pipe holds.
        let input = vec![b'x'; 700 * 1024];
        let output = BoundedCommandRunner
            .run_with_stdin(Path::new("."), "sh", &["-c", "cat"], &input)
            .expect("the bounded stdin path feeds and drains without deadlock");
        assert_eq!(output.status, 0);
        assert_eq!(output.stdout, input);
    }

    /// Review round 2 (look): the input feed is awaited within the
    /// deadline like the readers. A child that exits successfully without
    /// reading its input while a descendant holds the stdin pipe open must
    /// bound the call at the deadline and say so. With the writer left out
    /// of the wait, the call returned Ok at once — the write failure lost,
    /// the blocked writer leaked — and this test goes red.
    #[cfg(unix)]
    #[test]
    fn a_stdin_writer_is_awaited_within_the_deadline() {
        // The child exits 0 at once; the background sleep holds the stdin
        // pipe open without reading it, its stdout and stderr aside. The
        // hold goes through a saved descriptor (exec 3<&0, then <&3), not
        // through fd 0 inheritance: sh gives background jobs /dev/null as
        // stdin, and on dash that redirect wins over <&0 — the job's stdin
        // ends up /dev/null and the writer gets a broken pipe instead of
        // blocking — so only the saved descriptor holds the pipe on every
        // shell (review round 3 blocking, round 4 look). The input is far
        // larger than a pipe holds, so the writer blocks.
        let input = vec![b'x'; 1024 * 1024];
        let started = Instant::now();
        let error = BoundedCommandRunner
            .run_stdin_bounded(
                Path::new("."),
                "sh",
                &[
                    "-c",
                    "exec 3<&0; sleep 30 <&3 >/dev/null 2>/dev/null & exit 0",
                ],
                &input,
                std::time::Duration::from_millis(1500),
                1 << 20,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("did not answer within 1s"),
            "{error}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "a held stdin pipe is bounded at the deadline, not joined forever"
        );
    }

    /// The shared runner stays unbounded BY DECISION (issue #328, review
    /// round 1 blocking): the TOI-004 bound belongs to the side-pane class,
    /// and one-shot commands must read large outputs whole — a working tree
    /// whose `git status --untracked-files=all` exceeds 1 MiB made `enter`
    /// fail outright when the bound sat on the shared runner. This test
    /// pins that decision: the shared runner reads a flood whole, where
    /// [`BoundedCommandRunner`] kills it over the cap.
    #[cfg(unix)]
    #[test]
    fn the_shared_runner_reads_a_large_output_whole_by_decision() {
        let output = ProcessCommandRunner
            .run(Path::new("."), "sh", &["-c", "yes x | head -c 2000000"])
            .expect("the shared runner is unbounded by decision");
        assert_eq!(output.status, 0);
        assert_eq!(output.stdout.len(), 2_000_000);
    }
}
