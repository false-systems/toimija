//! Bounded, no-follow reads of the files a repository or workspace declares.
//!
//! `.toimija/repo.yaml`, `.toimija/workspace.yaml` and the dependency
//! manifests a workspace reads are data, never programs — but they are still
//! files inside a folder someone else may have prepared. A committed symlink
//! at the file's own last component must never be followed out of the folder,
//! and no read is unbounded. Every declared-file read goes through here: the
//! file is opened no-follow ([`crate::owned::open_nofollow`], `O_NOFOLLOW` on
//! Unix, so the kernel refuses a last-component link at open time rather than
//! a check that a swap could race), the opened handle is validated as a
//! regular file, and at most [`MAX_FILE_BYTES`] bytes are read.
//!
//! One helper keeps one bound and one refusal vocabulary across every
//! declared-file read; `workspace::relationships` reads its manifests through
//! it too. What the caller does with a refusal — an error, or a named gap —
//! is the caller's contract; this module only refuses to read.
//!
//! Scope, stated plainly: on Unix, the no-follow guarantee covers the file's
//! own last component. A symlinked *parent* directory (`.toimija` itself, say)
//! is still followed on the way to the file; hardening parent components needs
//! dirfd-relative opens and is recorded separately for D-15, not claimed here.
//! Off Unix, `open_nofollow` is a check-then-open best-effort fallback, not an
//! equivalent race-free guarantee; support and any stronger guarantee there
//! need separate owner review.

use std::fs;
use std::io::Read as _;
use std::path::Path;

/// The most a declared-file read contributes: 1 MiB.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Read `path` whole, up to [`MAX_FILE_BYTES`].
///
/// On Unix, a symlink or any other non-regular file is refused ("not a
/// regular file; not followed"), never followed; a larger file is refused
/// ("file exceeds the 1 MiB read limit"). `NotFound` is the caller's to map:
/// an absent config and an unreadable one are different facts. Off Unix, the
/// fallback is best-effort only and does not claim the same race-free
/// guarantee.
///
/// On Unix, the no-follow guarantee is enforced by the kernel at open time,
/// not by a metadata check a swap could race: the open passes `O_NOFOLLOW`,
/// so a symlink at the file's own last component is refused by the open
/// itself, and the regular-file check below validates the handle actually
/// opened, never a path re-resolved later. The open also passes `O_NONBLOCK`:
/// a FIFO opened for reading would otherwise wait for a writer forever
/// (second review finding), while the flag is inert for a regular file — so a
/// FIFO or any other non-regular file is refused by the handle's own metadata
/// instead of hanging the read. Parent components are the separate D-15
/// hardening question; this read does not claim to solve those. Off-Unix
/// support and any stronger guarantee need owner review.
pub fn read(path: &Path) -> std::io::Result<String> {
    let open = |options: &mut fs::OpenOptions| -> std::io::Result<fs::File> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            options.open(path)
        }
        #[cfg(not(unix))]
        {
            crate::owned::open_nofollow(path, options)
        }
    };
    let file = open(fs::OpenOptions::new().read(true)).map_err(|error| {
        // Keep the established refusal vocabulary whatever the kernel said.
        if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            std::io::Error::other("not a regular file; not followed")
        } else {
            error
        }
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file; not followed"));
    }
    let mut text = String::new();
    file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(std::io::Error::other("file exceeds the 1 MiB read limit"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regular_file_is_read_whole() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("repo.yaml");
        fs::write(&path, "repo:\n  name: demo\n").unwrap();
        assert_eq!(read(&path).unwrap(), "repo:\n  name: demo\n");
    }

    #[test]
    fn an_absent_file_is_not_found_for_the_caller_to_map() {
        let temp = tempfile::tempdir().unwrap();
        let error = read(&temp.path().join("repo.yaml")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_hanging() {
        // Second review finding: a FIFO opened for reading blocks until a
        // writer appears, so the read must not hang on one. The read runs on
        // its own thread with a bounded wait, so a regression fails the test
        // instead of hanging the suite.
        let temp = tempfile::tempdir().unwrap();
        let fifo = temp.path().join("repo.yaml");
        let path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(read(&fifo));
        });
        let result = received.recv_timeout(std::time::Duration::from_secs(5));
        match result {
            Ok(Err(error)) => {
                assert!(error.to_string().contains("not a regular file"), "{error}");
            }
            Ok(Ok(text)) => panic!("a FIFO was read as a file: {text:?}"),
            Err(_) => panic!("reading a FIFO hung for 5s"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_refused_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("repo.yaml");
        fs::write(&target, "repo:\n  role: canary\n").unwrap();
        let link = temp.path().join("repo.yaml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = read(&link).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
        // A dangling link is refused too, not mapped to NotFound.
        let dangling = temp.path().join("dangling.yaml");
        std::os::unix::fs::symlink(outside.path().join("gone.yaml"), &dangling).unwrap();
        let error = read(&dangling).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
        // A directory is refused by the opened handle's own metadata.
        let dir = temp.path().join("dir.yaml");
        fs::create_dir_all(&dir).unwrap();
        let error = read(&dir).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    /// WP-04 review finding: a metadata check followed by an ordinary open
    /// lets a final-component swap race the check. The no-follow guarantee
    /// must hold at open time. A swapper thread toggles the path between a
    /// regular file and a symlink to an outside canary while this thread
    /// reads; the invariant is that the canary is never read — a read either
    /// returns the regular file's content or refuses (fail closed).
    #[cfg(unix)]
    #[test]
    fn a_final_component_swap_is_never_followed() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let canary = "OUTSIDE-CANARY-CONTENT";
        let target = outside.path().join("target.yaml");
        fs::write(&target, canary).unwrap();
        let path = temp.path().join("repo.yaml");
        let regular = "repo:\n  name: demo\n";
        fs::write(&path, regular).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let swapping = {
            let stop = stop.clone();
            let path = path.clone();
            let target = target.clone();
            let staged = temp.path().join("staged.yaml");
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    // Replace the path with a symlink to the outside canary…
                    let _ = fs::remove_file(&path);
                    let _ = std::os::unix::fs::symlink(&target, &path);
                    // …and back to a regular file, atomically via rename.
                    let _ = fs::write(&staged, regular);
                    let _ = fs::rename(&staged, &path);
                }
            })
        };
        for _ in 0..2000 {
            if let Ok(text) = read(&path) {
                assert!(
                    !text.contains(canary),
                    "the outside canary was read through a swapped link"
                );
            }
            // Err is a refused link or a mid-swap absence: fail closed.
        }
        stop.store(true, Ordering::Relaxed);
        swapping.join().unwrap();
    }

    #[test]
    fn an_oversize_file_is_refused_at_the_bound() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("workspace.yaml");
        let mut text = String::from("role: demo\n# ");
        text.push_str(&"x".repeat(MAX_FILE_BYTES as usize));
        fs::write(&path, text).unwrap();
        let error = read(&path).unwrap_err();
        assert!(
            error.to_string().contains("exceeds the 1 MiB read limit"),
            "{error}"
        );
        // Exactly at the bound still reads.
        let exact = temp.path().join("exact.yaml");
        let mut text = String::from("# ");
        text.push_str(&"x".repeat(MAX_FILE_BYTES as usize - 3));
        text.push('\n');
        assert_eq!(text.len(), MAX_FILE_BYTES as usize);
        fs::write(&exact, text).unwrap();
        assert_eq!(read(&exact).unwrap().len(), MAX_FILE_BYTES as usize);
    }
}
