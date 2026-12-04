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
}
