//! `toimija hook install` — a post-checkout hook that surfaces what needs a
//! human, in every worktree of a clone. The hook runs `toimija pending --quick` and
//! never holds up a checkout.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::command::CommandRunner;

/// The line by which a later install recognises the hook it wrote.
const MARKER: &str =
    "# Installed by `toimija hook install`: surface what needs a human on checkout.";

/// The hook `install` writes: the surfacing is toimija's; whatever happens,
/// the checkout goes on. `pending` bounds each tool it asks (a stalled ohjaa
/// or sykli is a gap after a few seconds), so this call cannot hang.
fn script() -> String {
    format!("#!/bin/sh\n{MARKER}\ntoimija pending --quick || true\n")
}

/// `toimija hook install`: the post-checkout hook in the clone's common git
/// folder, so every worktree has it. Another hook already there is left alone.
pub fn install(runner: &dyn CommandRunner, cwd: &Path) -> Result<i32> {
    let output = runner
        .run(
            cwd,
            "git",
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--git-path",
                "hooks",
            ],
        )
        .context("not inside a git repository")?;
    if output.status != 0 {
        bail!("not inside a git repository");
    }
    // WP-08B FS-005 / WI-6b: these two lines are paths used as filesystem
    // identity — the folder a hook is written into and the path it is
    // compared against — so they decode byte-exactly, never lossily. A U+FFFD
    // string could alias two distinct hook locations into one and install a
    // hook where git would never run it.
    let mut lines = output.stdout.split(|byte| *byte == b'\n').map(|line| {
        // As `str::lines`: a carriage return before the newline belongs to
        // the line ending, not to the path.
        line.strip_suffix(b"\r").unwrap_or(line)
    });
    let (Some(common), Some(active)) = (lines.next(), lines.next()) else {
        bail!("git did not say where this clone keeps its hooks");
    };
    let common = crate::path_codec::from_git_bytes(common);
    let active = crate::path_codec::from_git_bytes(active);
    let folder = common.join("hooks");
    if active != folder {
        eprintln!(
            "toimija hook install: refusing: core.hooksPath sends git to {}, so a hook in {} would never run; unset it, or run `toimija pending --quick || true` from the post-checkout hook there",
            crate::path_codec::display(&active),
            crate::path_codec::display(&folder)
        );
        return Ok(3);
    }
    let path = folder.join("post-checkout");
    let wanted = script();
    if path.is_symlink() {
        eprintln!(
            "toimija hook install: refusing a symlink at {}",
            crate::path_codec::display(&path)
        );
        return Ok(3);
    }
    match std::fs::read(&path) {
        Ok(existing) if existing == wanted.as_bytes() => {
            println!("unchanged: {}", crate::path_codec::display(&path));
            return Ok(0);
        }
        Ok(existing)
            if existing == format!("#!/bin/sh\n{MARKER}\ntoimija pending || true\n").as_bytes() =>
        {
            crate::atomic_write::replace_before_rename(
                &path,
                &folder,
                wanted.as_bytes(),
                |temp| {
                    executable(temp)?;
                    if !std::fs::symlink_metadata(&path)?.is_file()
                        || std::fs::read(&path)? != existing
                    {
                        return Err(std::io::Error::other(
                            "post-checkout hook changed during install",
                        ));
                    }
                    Ok(())
                },
            )?;
            println!("updated: {}", crate::path_codec::display(&path));
            return Ok(0);
        }
        Ok(existing) => {
            let why = if String::from_utf8_lossy(&existing).contains(MARKER) {
                "is a toimija hook someone has edited"
            } else {
                "exists, and toimija did not write it"
            };
            eprintln!(
                "toimija hook install: refusing: {} {why}; toimija leaves it as it is. Run `toimija pending --quick || true` from it to surface what needs a human",
                crate::path_codec::display(&path)
            );
            return Ok(3);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => bail!("cannot read {}: {error}", crate::path_codec::display(&path)),
    }
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("cannot write {}", crate::path_codec::display(&folder)))?;
    // create_new (O_EXCL) refuses an existing path — a symlink included — so
    // the read above and this write cannot race, and a dangling link is never
    // followed.
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!(
                "toimija hook install: refusing: {} appeared while installing; toimija leaves it as it is",
                crate::path_codec::display(&path)
            );
            return Ok(3);
        }
        Err(error) => bail!(
            "cannot write {}: {error}",
            crate::path_codec::display(&path)
        ),
    };
    file.write_all(wanted.as_bytes())
        .with_context(|| format!("cannot write {}", crate::path_codec::display(&path)))?;
    executable(&path)
        .with_context(|| format!("cannot write {}", crate::path_codec::display(&path)))?;
    println!("installed: {}", crate::path_codec::display(&path));
    Ok(0)
}

#[cfg(unix)]
fn executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// Git for Windows runs hooks through its own `sh`, executable bit or not.
#[cfg(not(unix))]
fn executable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_surfaces_pending_and_never_holds_up_a_checkout() {
        let script = script();
        assert!(script.starts_with("#!/bin/sh\n"), "{script}");
        assert!(script.contains(MARKER), "{script}");
        assert!(
            script.contains("toimija pending --quick || true"),
            "{script}"
        );
    }

    /// WP-08B FS-005 / WI-6b (#324): the common dir and the active hooks path
    /// are filesystem identity, compared byte-exactly. Two locations that
    /// differ only in a non-UTF-8 byte are distinct directories; lossy, they
    /// alias to one U+FFFD path and the refusal is skipped, installing a hook
    /// where git would never run it. The strictness removed, that alias
    /// appears and this test goes red.
    #[cfg(unix)]
    #[test]
    fn install_compares_hook_paths_byte_exactly_never_lossy() {
        use std::os::unix::ffi::OsStrExt as _;

        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().as_os_str().as_bytes();
        // common dir = <base>/.git\xff, active hooks = <base>/.git\xfe/hooks:
        // byte-exact these differ, lossy both decode to <base>/.git�/hooks.
        let mut stdout = base.to_vec();
        stdout.extend_from_slice(b"/.git\xff\n");
        stdout.extend_from_slice(base);
        stdout.extend_from_slice(b"/.git\xfe/hooks\n");

        struct Stub(Vec<u8>);
        impl CommandRunner for Stub {
            fn run(
                &self,
                _cwd: &Path,
                _program: &str,
                _args: &[&str],
            ) -> std::io::Result<crate::command::CommandOutput> {
                Ok(crate::command::CommandOutput {
                    status: 0,
                    stdout: self.0.clone(),
                    stderr: Vec::new(),
                })
            }
        }

        // Byte-exact, the active hooks path is not the default under the
        // common dir, so installing here must be refused (exit 3) before any
        // file is written.
        assert_eq!(install(&Stub(stdout), temp.path()).unwrap(), 3);
    }
}
