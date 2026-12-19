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
    let text = output.stdout_lossy();
    let mut lines = text.lines();
    let (Some(common), Some(active)) = (lines.next(), lines.next()) else {
        bail!("git did not say where this clone keeps its hooks");
    };
    let folder = Path::new(common).join("hooks");
    if Path::new(active) != folder {
        eprintln!(
            "toimija hook install: refusing: core.hooksPath sends git to {active}, so a hook in {} would never run; unset it, or run `toimija pending --quick || true` from the post-checkout hook there",
            folder.display()
        );
        return Ok(1);
    }
    let path = folder.join("post-checkout");
    let wanted = script();
    if path.is_symlink() {
        eprintln!(
            "toimija hook install: refusing a symlink at {}",
            path.display()
        );
        return Ok(1);
    }
    match std::fs::read(&path) {
        Ok(existing) if existing == wanted.as_bytes() => {
            println!("unchanged: {}", path.display());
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
            println!("updated: {}", path.display());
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
                path.display()
            );
            return Ok(1);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => bail!("cannot read {}: {error}", path.display()),
    }
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("cannot write {}", folder.display()))?;
    // create_new (O_EXCL) refuses an existing path — a symlink included — so
    // the read above and this write cannot race, and a dangling link is never
    // followed.
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!(
                "toimija hook install: refusing: {} appeared while installing; toimija leaves it as it is",
                path.display()
            );
            return Ok(1);
        }
        Err(error) => bail!("cannot write {}: {error}", path.display()),
    };
    file.write_all(wanted.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;
    executable(&path).with_context(|| format!("cannot write {}", path.display()))?;
    println!("installed: {}", path.display());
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
}
