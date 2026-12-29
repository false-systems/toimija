//! `toimija side`: the project view kept on screen in a narrow pane beside
//! the terminal where the work is done.
//!
//! It is an ordinary foreground command that redraws in place, so it works
//! in any split of any terminal and in a multiplexer pane. It lives as long
//! as its pane: no daemon, and nothing is written. The keyboard stays in the
//! terminal beside it, so it takes clicks and the wheel; text in it is
//! selected with Shift held.
//!
//! A tick (every [`TICK`]) reads a few file times for each repository shown
//! and starts no process. Every [`BUSY_RECHECK`] the view is built again:
//! git and sykli are asked about a repository whose files moved, and on a
//! timer for uncommitted edits, which touch no file git keeps:
//! [`BUSY_RECHECK`] where a session is open or a gate runs,
//! [`QUIET_RECHECK`] elsewhere. `git status` where the shell is runs every
//! [`BUSY_RECHECK`] too. The other tools are asked every [`TOOLS_RECHECK`],
//! off the thread that draws: vessa for the agent sessions of the last day,
//! from the snapshot it has, and ohjaa for its summary.

use std::collections::BTreeMap;
use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};

use crate::command::CommandRunner;
use crate::project::{self, Asked, View};
use crate::workspace;

mod follow;
mod look;
mod tools;

/// The width asked for when this command opens its own pane, in columns.
pub const PANE_COLUMNS: u16 = 38;
/// The title the view gives its pane, by which `--open` finds it again.
pub const PANE_TITLE: &str = "toimija side";
const TICK: Duration = Duration::from_millis(1500);
/// How long a frame stands while something on screen is moving.
const FRAME: Duration = Duration::from_millis(160);
/// The mark that turns while something is being asked.
const TURNING: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
/// How often uncommitted edits are looked for where a session is at work.
const BUSY_RECHECK: Duration = Duration::from_secs(20);
/// And where nobody is.
const QUIET_RECHECK: Duration = Duration::from_secs(180);
/// How often vessa and ohjaa are asked again.
const TOOLS_RECHECK: Duration = Duration::from_secs(120);

/// The file times that move when a repository's commits, index, branch or
/// receipts do. Equal fingerprints mean git and sykli need not be asked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fingerprint(Vec<Option<(SystemTime, u64)>>);

pub fn fingerprint(dir: &Path) -> Fingerprint {
    let git_dir = git_dir(dir);
    let stamp = |path: PathBuf| {
        std::fs::metadata(path)
            .ok()
            .and_then(|found| Some((found.modified().ok()?, found.len())))
    };
    // T-6: the three sykli directory stats below are the registered set —
    // defined in the read-scope register (src/read_scope.rs), not here, so
    // the register cannot contradict the reads the code performs (review
    // finding: these three were unregistered while the register denied
    // unnamed `.sykli/` reads). Metadata only: mtime + length of the
    // directories, never content.
    let [sykli_receipts, worktree_receipts, sykli_runs] =
        crate::read_scope::side_fingerprint_paths(&git_dir, dir, &common_dir(&git_dir));
    Fingerprint(vec![
        stamp(git_dir.join("HEAD")),
        stamp(git_dir.join("index")),
        stamp(git_dir.join("logs/HEAD")),
        stamp(git_dir.join("packed-refs")),
        stamp(git_dir.join("FETCH_HEAD")),
        stamp(sykli_receipts),
        stamp(worktree_receipts),
        // A gate that starts adds its run here, in the clone's own git
        // directory, whichever working copy it runs in.
        stamp(sykli_runs),
    ])
}

/// The git directory a working copy's own one shares with the others of
/// its clone: where its `commondir` file says, or itself.
fn common_dir(git_dir: &Path) -> PathBuf {
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()),
        Err(_) => git_dir.to_path_buf(),
    }
}

/// The git directory of the working copy at `dir`: `.git`, or where a
/// `.git` file says it is.
fn git_dir(dir: &Path) -> PathBuf {
    let dot_git = dir.join(".git");
    match std::fs::read_to_string(&dot_git) {
        Ok(text) => match text.trim().strip_prefix("gitdir:") {
            Some(path) => dir.join(path.trim()),
            None => dot_git,
        },
        Err(_) => dot_git,
    }
}

struct Kept {
    fingerprint: Fingerprint,
    asked: Asked,
    at: Instant,
}

/// What was last learned of each repository, and when.
#[derive(Default)]
pub struct Memory {
    kept: BTreeMap<String, Kept>,
    /// The file times the last view was built from.
    seen: Option<Vec<Fingerprint>>,
}

/// The file times a view of these repositories rests on: the workspace
/// file, and for each repository its git files, the sessions of each of its
/// worktrees and the folder its clone keeps its handovers in.
fn stamps(root: &Path, names: &[String]) -> Vec<Fingerprint> {
    let stamp = |path: PathBuf| {
        std::fs::metadata(path)
            .ok()
            .and_then(|found| Some((found.modified().ok()?, found.len())))
    };
    let mut all = vec![Fingerprint(vec![stamp(
        root.join(workspace::WORKSPACE_PATH),
    )])];
    for name in names {
        let dir = root.join(name);
        all.push(fingerprint(&dir));
        let common = common_dir(&git_dir(&dir));
        let mut held = vec![
            stamp(common.join(crate::work::HANDOVERS_DIR)),
            stamp(dir.join(".toimija/sessions")),
        ];
        held.extend(
            crate::work::checkouts(&common)
                .0
                .iter()
                .map(|copy| stamp(copy.dir.join(".toimija/sessions"))),
        );
        all.push(Fingerprint(held));
    }
    all
}

impl Memory {
    /// Forget everything: the next view asks every repository again.
    pub fn clear(&mut self) {
        self.kept.clear();
        self.seen = None;
    }

    /// Whether any file the last view rests on has moved since. A handful
    /// of file times for each repository shown; no file is read and no
    /// process is started.
    pub fn moved(&self, root: &Path) -> bool {
        let names: Vec<String> = self.kept.keys().cloned().collect();
        self.seen.as_ref() != Some(&stamps(root, &names))
    }

    /// Build the view. `ask` is handed only the repositories whose files
    /// moved or whose answer is older than the recheck time allows; with
    /// nothing to ask it is not called, and no process is started.
    pub fn view(
        &mut self,
        runner: &(dyn CommandRunner + Sync),
        root: &Path,
        only: Option<&str>,
        now: Instant,
        ask: &mut dyn FnMut(&[String]) -> BTreeMap<String, Asked>,
    ) -> Result<View> {
        let packet = workspace::build(runner, root)?;
        let mut stale = Vec::new();
        let mut prints = BTreeMap::new();
        for name in project::shown(&packet, root, only)? {
            let fresh = fingerprint(&root.join(&name));
            let busy = packet
                .repositories
                .iter()
                .any(|repository| repository.name == name && !repository.sessions.is_empty());
            // A gate seen running is asked about again soon: one that was
            // killed moves no file when it ends.
            let gating = self
                .kept
                .get(&name)
                .is_some_and(|known| known.asked.proof.as_deref() == Some("pending"));
            let recheck = if busy || gating {
                BUSY_RECHECK
            } else {
                QUIET_RECHECK
            };
            let current = self.kept.get(&name).is_some_and(|known| {
                known.fingerprint == fresh && now.duration_since(known.at) < recheck
            });
            if !current {
                stale.push(name.clone());
            }
            prints.insert(name, fresh);
        }
        if !stale.is_empty() {
            for (name, asked) in ask(&stale) {
                let fingerprint = prints.get(&name).cloned().unwrap_or_default();
                self.kept.insert(
                    name,
                    Kept {
                        fingerprint,
                        asked,
                        at: now,
                    },
                );
            }
        }
        // Only what is shown is remembered, so `moved` watches just that.
        self.kept.retain(|name, _| prints.contains_key(name));
        let names: Vec<String> = self.kept.keys().cloned().collect();
        self.seen = Some(stamps(root, &names));
        let kept = &self.kept;
        project::build_from(&packet, root, only, &mut |name, _| {
            kept.get(name)
                .map(|known| known.asked.clone())
                .unwrap_or_default()
        })
    }
}

pub struct Options {
    pub project: Option<String>,
    /// The project came from the session that opened the pane, not from a
    /// person: a pane that follows a shell keeps following, with this project
    /// where the shell is in no repository.
    pub inferred_project: bool,
    pub once: bool,
    pub width: Option<usize>,
    /// Narrow this pane to [`PANE_COLUMNS`] first, where the terminal can be
    /// asked to. Set by `--open`.
    pub fit: bool,
    /// The shell the pane was opened from: the view follows the repository
    /// that shell is working in. Set by `--open`.
    pub follow: Option<u32>,
    /// Where that shell's terminal is, to type into it: `tmux:<pane>` or
    /// `ghostty:<device>`. Set by `--open`.
    pub beside: Option<String>,
}

/// At a workspace folder, a live wrapped session can say more than its
/// directory. Read its declared repo paths, never its conversation.
pub fn session_project(
    runner: &dyn CommandRunner,
    root: &Path,
    cwd: &Path,
    focused_pid: Option<u32>,
) -> Result<Option<String>> {
    if follow::here(root, cwd).is_some() {
        return Ok(None);
    }
    let Some(state) = crate::session::outside_root() else {
        return Ok(None);
    };
    let marker = if let Some(pid) = focused_pid {
        crate::sessions::report(runner, &state)?
            .sessions
            .into_iter()
            .find(|session| session.marker.pid == pid)
            .map(|session| session.marker)
    } else {
        crate::session::ambient_session(&state)
            .map(|(_, dir)| crate::session::load_marker(&dir))
            .transpose()?
    };
    let Some(marker) = marker else {
        return Ok(None);
    };
    let (Ok(folder), Ok(root), Ok(cwd)) = (
        Path::new(&marker.worktree).canonicalize(),
        root.canonicalize(),
        cwd.canonicalize(),
    ) else {
        return Ok(None);
    };
    if !folder.starts_with(&root) || !cwd.starts_with(&folder) {
        return Ok(None);
    }
    let repositories: Vec<_> = marker
        .scope
        .iter()
        .filter_map(|scope| crate::sessions::resolve_scope(scope, Some(&folder)))
        .filter_map(|path| follow::here(&root, &path))
        .map(|here| here.repository)
        .collect();
    if repositories.is_empty() {
        return Ok(None);
    }
    let mut projects = workspace::load(&root)?.projects;
    projects.retain(|project| {
        repositories
            .iter()
            .all(|repo| project.repositories.contains(repo))
    });
    projects.sort_by_key(|project| project.repositories.len());
    Ok(match projects.as_slice() {
        [first, second, ..] if first.repositories.len() == second.repositories.len() => None,
        [first, ..] => Some(first.name.clone()),
        [] => None,
    })
}

/// Print the view once, or keep it on screen when standard output is a
/// terminal. Exit code 4 when part of it could not be read.
pub fn run(
    runner: &(dyn CommandRunner + Sync),
    root: &Path,
    cwd: &Path,
    options: Options,
) -> Result<i32> {
    let start = follow::here(root, cwd);
    let members: Vec<(String, Vec<String>)> = workspace::load(root)?
        .projects
        .into_iter()
        .map(|project| (project.name, project.repositories))
        .collect();
    let only = options.project.clone().or_else(|| {
        start
            .as_ref()
            .and_then(|here| project_of(&members, &here.repository))
    });
    if options.once || !std::io::stdout().is_terminal() {
        let view = project::build(runner, root, only.as_deref())?;
        let width = options.width.unwrap_or(usize::from(PANE_COLUMNS));
        print!("{}", project::render_text(&view, width));
        return Ok(if view.warnings.is_empty() { 0 } else { 4 });
    }
    #[cfg(unix)]
    {
        live(root, options, members, only, start)
    }
    #[cfg(not(unix))]
    {
        anyhow::bail!("the live view needs a Unix terminal; use --once")
    }
}

#[cfg(unix)]
mod screen {
    use std::io::Write as _;
    use std::sync::OnceLock;

    static SAVED: OnceLock<libc::termios> = OnceLock::new();

    /// The terminal as it was, put back on drop and on panic.
    pub struct Screen;

    pub fn enter() -> std::io::Result<Screen> {
        // SAFETY: tcgetattr and tcsetattr are given a valid descriptor and a
        // termios this function owns.
        unsafe {
            let mut mode: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut mode) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let _ = SAVED.set(mode);
            // Keys arrive one at a time and are not echoed. Signals stay on,
            // so ctrl-c still ends the command.
            mode.c_lflag &= !(libc::ICANON | libc::ECHO);
            mode.c_cc[libc::VMIN] = 0;
            mode.c_cc[libc::VTIME] = 0;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &mode) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            before(info);
        }));
        // The alternate screen, so nothing is left in the scrollback; no cursor.
        let mut out = std::io::stdout().lock();
        out.write_all(b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b]2;toimija side\x07")?;
        out.flush()?;
        Ok(Screen)
    }

    pub fn restore() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b"\x1b[?1006l\x1b[?1000l\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
        if let Some(mode) = SAVED.get() {
            // SAFETY: the termios is the one tcgetattr filled in.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, mode);
            }
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            restore();
        }
    }

    /// Columns and rows of the terminal, when it says.
    pub fn size() -> Option<(usize, usize)> {
        // SAFETY: TIOCGWINSZ fills the winsize it is given.
        unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            (libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) == 0
                && size.ws_col > 0
                && size.ws_row > 0)
                .then(|| (usize::from(size.ws_col), usize::from(size.ws_row)))
        }
    }

    /// Columns, and the width of the terminal in pixels when it says.
    #[cfg(target_os = "macos")]
    pub fn columns_and_pixels() -> Option<(usize, usize)> {
        // SAFETY: TIOCGWINSZ fills the winsize it is given.
        unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            (libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) == 0 && size.ws_col > 0)
                .then(|| (usize::from(size.ws_col), usize::from(size.ws_xpixel)))
        }
    }

    /// A key as the view understands it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Key {
        Up,
        Down,
        Back,
        Char(u8),
        /// A press of the first mouse button, at a column and row from 1.
        Click {
            column: usize,
            row: usize,
        },
        /// A turn of the wheel: up is negative.
        Wheel(i8),
    }

    /// A mouse report as a terminal sends it after `ESC [ <`: the button,
    /// column and row, then `M` for a press. A release, another button or
    /// anything malformed is nothing.
    pub fn mouse(report: &str) -> Option<Key> {
        let numbers = report.strip_suffix('M')?;
        let mut parts = numbers.split(';').map(|part| part.parse::<usize>().ok());
        let (button, column, row) = (parts.next()??, parts.next()??, parts.next()??);
        match button {
            0 => Some(Key::Click { column, row }),
            64 => Some(Key::Wheel(-1)),
            65 => Some(Key::Wheel(1)),
            _ => None,
        }
    }

    /// One key, waiting at most `wait`. An arrow arrives as three bytes; a
    /// lone escape means back.
    pub fn read_key(wait: std::time::Duration) -> Option<Key> {
        let soon = std::time::Duration::from_millis(15);
        match key(wait)? {
            0x1b => match key(soon) {
                Some(b'[' | b'O') => match key(soon) {
                    Some(b'A') => Some(Key::Up),
                    Some(b'B') => Some(Key::Down),
                    Some(b'<') => {
                        let mut report = String::new();
                        while report.len() < 24 {
                            match key(soon) {
                                Some(byte) => {
                                    report.push(char::from(byte));
                                    if byte == b'M' || byte == b'm' {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                        mouse(&report)
                    }
                    _ => None,
                },
                _ => Some(Key::Back),
            },
            0x7f | 0x08 => Some(Key::Back),
            byte => Some(Key::Char(byte)),
        }
    }

    /// Set once the terminal is gone: its other end was closed, and no
    /// key will ever come.
    static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Whether the terminal this view draws in has gone away. A terminal
    /// that closes a pane does not always signal the program in it, so
    /// this is how the view learns that it has no pane any more.
    pub fn gone() -> bool {
        GONE.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What reading one byte gave.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Read {
        Byte(u8),
        Nothing,
        /// The other end is closed.
        Gone,
    }

    /// One byte from `fd`, waiting at most `wait`.
    pub fn read_from(fd: libc::c_int, wait: std::time::Duration) -> Read {
        let mut watched = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: one valid pollfd, and a one-byte buffer for read.
        unsafe {
            if libc::poll(&mut watched, 1, millis) <= 0 {
                return Read::Nothing;
            }
            if watched.revents & libc::POLLNVAL != 0 {
                return Read::Gone;
            }
            let mut byte = 0u8;
            match libc::read(fd, (&raw mut byte).cast(), 1) {
                1 => Read::Byte(byte),
                // Ready to read and nothing there is the end of input.
                0 => Read::Gone,
                _ => match std::io::Error::last_os_error().kind() {
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock => {
                        Read::Nothing
                    }
                    _ => Read::Gone,
                },
            }
        }
    }

    /// One key, waiting at most `wait`. `None` when none came.
    pub fn key(wait: std::time::Duration) -> Option<u8> {
        match read_from(libc::STDIN_FILENO, wait) {
            Read::Byte(byte) => Some(byte),
            Read::Nothing => None,
            Read::Gone => {
                GONE.store(true, std::sync::atomic::Ordering::Relaxed);
                None
            }
        }
    }
}

/// What the pane is showing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Showing {
    /// Where each repository of the projects stands.
    Projects,
    /// The branch graph of one repository.
    Graph(String),
    /// The declared relationships between the repositories shown.
    Relations,
    /// The agent sessions of the last day, as vessa read them.
    Agents,
}

impl Showing {
    /// Where this view stands in the row of views.
    fn number(&self) -> usize {
        match self {
            Showing::Projects => 0,
            Showing::Graph(_) => 1,
            Showing::Relations => 2,
            Showing::Agents => 3,
        }
    }
}

/// What a key asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asks {
    Quit,
    /// Read everything again.
    Again,
    /// Draw again: something on screen changed.
    Draw,
    Nothing,
}

/// The state a key changes: what is shown, which project, and which
/// repository is picked.
struct Pane {
    showing: Showing,
    only: Option<String>,
    /// The projects, to step through with `p`.
    projects: Vec<String>,
    /// Whether the project shown is the one the shell is working in. A key
    /// that picks a project holds until the shell changes directory.
    follows: bool,
    /// The repositories on screen, in order, and the one picked.
    repositories: Vec<String>,
    picked: usize,
    /// How many rows of the graph are scrolled past.
    scroll: std::cell::Cell<usize>,
}

impl Pane {
    fn picked(&self) -> Option<&str> {
        self.repositories.get(self.picked).map(String::as_str)
    }

    /// The repository whose branches this view reads: the one it draws,
    /// and in view 4, which draws none, the one picked, whose reviews and
    /// gates say what needs a person.
    fn graph_wanted(&self) -> Option<String> {
        match &self.showing {
            Showing::Projects | Showing::Agents => self.picked().map(str::to_string),
            Showing::Graph(name) => Some(name.clone()),
            Showing::Relations => None,
        }
    }

    #[cfg(unix)]
    fn press(&mut self, key: screen::Key) -> Asks {
        use screen::Key;
        match (&self.showing, key) {
            (_, Key::Char(b'q')) => Asks::Quit,
            (_, Key::Char(b'r')) => Asks::Again,
            (_, Key::Char(b'1')) => {
                self.showing = Showing::Projects;
                Asks::Draw
            }
            (_, Key::Char(b'2')) => match self.picked() {
                Some(name) => {
                    self.showing = Showing::Graph(name.to_string());
                    Asks::Draw
                }
                None => Asks::Nothing,
            },
            (_, Key::Char(b'3')) => {
                self.showing = Showing::Relations;
                Asks::Draw
            }
            (_, Key::Char(b'4')) => {
                self.showing = Showing::Agents;
                Asks::Draw
            }
            (
                Showing::Graph(_) | Showing::Relations | Showing::Agents,
                Key::Back | Key::Char(b'p' | b'g' | b'h'),
            ) => {
                self.showing = Showing::Projects;
                Asks::Draw
            }
            (_, Key::Wheel(by)) => {
                let now = self.scroll.get();
                self.scroll.set(if by < 0 {
                    now.saturating_sub(3)
                } else {
                    now + 3
                });
                Asks::Draw
            }
            // A click is placed by what was drawn, which the pane does not
            // know: the loop that draws answers it.
            (_, Key::Click { .. }) => Asks::Nothing,
            (Showing::Projects, Key::Down | Key::Char(b'j')) => {
                if self.picked + 1 < self.repositories.len() {
                    self.picked += 1;
                }
                self.scroll.set(0);
                Asks::Draw
            }
            (Showing::Projects, Key::Up | Key::Char(b'k')) => {
                self.picked = self.picked.saturating_sub(1);
                self.scroll.set(0);
                Asks::Draw
            }
            (Showing::Projects, Key::Char(b'g' | b'\r' | b'\n' | b'l')) => match self.picked() {
                Some(name) => {
                    self.showing = Showing::Graph(name.to_string());
                    Asks::Draw
                }
                None => Asks::Nothing,
            },
            (Showing::Projects, Key::Char(b'p' | b'\t')) => {
                self.only = next_project(&self.projects, self.only.as_deref());
                self.follows = false;
                self.picked = 0;
                Asks::Draw
            }
            _ => Asks::Nothing,
        }
    }
}

/// The keys a view names in its last row, each with what it does there.
fn key_row(showing: &Showing) -> &'static [(&'static str, &'static str)] {
    match showing {
        Showing::Projects => &[
            ("click", "pick"),
            ("p", "project"),
            ("r", "read"),
            ("q", "quit"),
        ],
        // `p` steps through the projects in the first view only; elsewhere
        // it goes back to it, as `1` does.
        Showing::Relations | Showing::Agents | Showing::Graph(_) => {
            &[("1", "back"), ("r", "read"), ("q", "quit")]
        }
    }
}

/// What was learned of one repository's branches: the graph or why it
/// could not be read, the commits sykli counts each branch ahead of the
/// base, and the working copies with the handover left in each.
struct Seen {
    graph: Result<crate::graph::Graph, String>,
    ahead: std::collections::HashMap<String, u64>,
    /// When each branch last got a commit, in Unix seconds, or why they
    /// could not be read: a git that does not answer is said, not an empty
    /// map.
    committed: Result<std::collections::HashMap<String, u64>, String>,
    /// Ref names whose commit time could not be represented exactly (WP-08B
    /// FS-005 / WI-6b): said gaps, never lossy keys aliased into `committed`.
    committed_gaps: Vec<String>,
    copies: Vec<follow::WorkingCopy>,
    /// What sykli's records say of each tip's gate, by commit.
    gates: std::collections::HashMap<String, crate::graph::Gate>,
    at: Instant,
}

impl Seen {
    fn read(dir: &Path) -> Self {
        // The answer that gives a tip its proof also says what its gate is
        // doing: kept from the same sykli process, not asked for again.
        let gates = std::cell::RefCell::new(std::collections::HashMap::new());
        // A receipt read the read-scope register denied is said in the
        // graph's warnings, never silently dropped (review finding).
        let denials = std::cell::RefCell::new(Vec::new());
        let prover = |dir: &Path, commit: &str| {
            let (proof, gate) = crate::graph::sykli_said(dir, commit);
            denials.borrow_mut().extend(gate.gaps.iter().cloned());
            gates.borrow_mut().insert(commit.to_string(), gate);
            proof
        };
        // The live pane's children go through the bounded runner (TOI-004,
        // issue #328): this read is reachable only from the pane.
        let mut graph = crate::graph::build(
            &crate::command::BoundedCommandRunner,
            dir,
            "origin/main",
            &prover,
        )
        .map_err(|error| format!("{error:#}"));
        // One sykli process says how far ahead each branch is and what its
        // landing waits for from a person.
        let status = crate::graph::sykli_branch_status(dir);
        if let Ok(graph) = &mut graph {
            for gap in denials.borrow().iter() {
                if !graph.warnings.contains(gap) {
                    graph.warnings.push(gap.clone());
                }
            }
            crate::graph::with_approvals(graph, &status, &|commit| {
                crate::graph::carries_contract(dir, commit)
            });
        }
        let mut committed_gaps = Vec::new();
        let committed = committed_by_branch(
            &crate::command::BoundedCommandRunner,
            dir,
            &mut committed_gaps,
        );
        Self {
            graph,
            gates: gates.into_inner(),
            at: Instant::now(),
            ahead: status.as_ref().map(ahead_from).unwrap_or_default(),
            committed,
            committed_gaps,
            copies: follow::working_copies(dir),
        }
    }
}

impl Seen {
    /// Whether a gate was running on one of its tips when it was read.
    fn gating(&self) -> bool {
        self.gates.values().any(|gate| gate.running.is_some())
    }
}

/// When each branch, local or fetched, last got a commit: one git process.
/// A git that does not start or does not succeed is said, never an empty map.
/// Ref names that cannot be represented exactly are collected into `gaps`.
fn committed_by_branch(
    runner: &impl CommandRunner,
    dir: &Path,
    gaps: &mut Vec<String>,
) -> Result<std::collections::HashMap<String, u64>, String> {
    let output = runner
        .run(
            dir,
            "git",
            &[
                "for-each-ref",
                "--format=%(committerdate:unix) %(refname:short)",
                "refs/heads",
                "refs/remotes",
            ],
        )
        .map_err(|error| format!("git could not be run: {error}"))?;
    if output.status != 0 {
        return Err(format!("git for-each-ref failed (exit {})", output.status));
    }
    Ok(committed_from(&output.stdout, gaps))
}

/// The commit times by branch from `for-each-ref` output. WP-08B FS-005 /
/// WI-6b: a ref name is an identity — it is matched against the graph's
/// branch names — so it decodes strictly, never lossily. A name that is not
/// UTF-8 cannot be represented as a `&str` key, so it is a said gap collected
/// into `gaps` and excluded from the map, never a lossy U+FFFD key that could
/// alias another branch's commit time onto it.
fn committed_from(refs: &[u8], gaps: &mut Vec<String>) -> std::collections::HashMap<String, u64> {
    let mut by_branch = std::collections::HashMap::new();
    for line in refs
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let Some(space) = line.iter().position(|byte| *byte == b' ') else {
            continue;
        };
        let (at, rest) = line.split_at(space);
        let name = &rest[1..];
        // The timestamp is a numeric answer a U+FFFD cannot forge; the ref
        // name is the identity and decodes strictly.
        let Some(at) = std::str::from_utf8(at)
            .ok()
            .and_then(|at| at.parse::<u64>().ok())
        else {
            continue;
        };
        match crate::git::strict_name(name, "for-each-ref refname") {
            Ok(name) => {
                by_branch.insert(name.trim().to_string(), at);
            }
            Err(reason) => {
                let shown = crate::path_codec::display(&crate::path_codec::from_git_bytes(name));
                gaps.push(format!("{reason} ({shown})"));
            }
        }
    }
    by_branch
}

/// The files changed and not committed in the working copy at `top`, as
/// `git status --porcelain` lists them, every untracked file on its own as
/// the packet counts them. Without Git's optional index-refresh lock, as
/// `enter` and `graph` read: an agent committing there may hold it.
fn changed_in(runner: &impl CommandRunner, top: &Path) -> Result<Vec<String>, String> {
    let output = runner
        .run(top, "git", &CHANGED_IN)
        .map_err(|error| format!("git could not be run: {error}"))?;
    if output.status != 0 {
        return Err(format!("git status failed (exit {})", output.status));
    }
    Ok(work_lines(&output.stdout))
}

/// [`changed_in`]'s one process. `-z`: paths as they are, and a rename's
/// two paths apart, so no file name can pass for a rename.
const CHANGED_IN: [&str; 6] = [
    "--no-optional-locks",
    "status",
    "--porcelain",
    "--untracked-files=all",
    "-z",
    "--",
];

/// The entries of `git status --porcelain -z` output whose path is the
/// repository's work, a line each as `--porcelain` without `-z` shows them
/// (`XY path`, a rename `XY from -> to`): not Toimija's or sykli's own
/// files, which the packet does not count either ([`crate::git::is_work`]).
/// A rename is read by the path it now has.
fn work_lines(porcelain: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut entries = porcelain
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty());
    while let Some(entry) = entries.next() {
        // WP-08B FS-005 / WI-6b: this lossy decode is left in place on
        // purpose, and is display-only. The lines produced reach the pane
        // through `changed_in` → `Scene::changed` → `look::you_are_here`,
        // which only counts them and renders them as text; they are never
        // compared as content, passed back to git, or used as map keys. The
        // one comparison made on the path here, `is_work`, matches it against
        // the pure-ASCII constants `.toimija`, `.sykli` and
        // `.toimija/repo.yaml`, which a U+FFFD replacement character cannot
        // forge — so a lossy and a byte-exact decode classify every path
        // identically, and no identity is decided from the lossy string.
        let entry = String::from_utf8_lossy(entry);
        let status = entry.get(..2).unwrap_or_default();
        let path = entry.get(3..).unwrap_or_default();
        // A rename or a copy is followed by the path it came from. This path
        // is only rendered into the display line (see the note above), never
        // compared or matched as identity, so it stays lossy too.
        let from = status
            .contains(['R', 'C'])
            .then(|| entries.next())
            .flatten()
            .map(|from| String::from_utf8_lossy(from).into_owned());
        if !crate::git::is_work(Path::new(path)) {
            continue;
        }
        let path = shown(path);
        lines.push(match from {
            Some(from) => format!("{status} {} -> {path}", shown(&from)),
            None => format!("{status} {path}"),
        });
    }
    lines
}

/// A file name as the pane shows it: each control character written as an
/// escape (`\n`, `\u{1b}`), so a name can never act on the terminal.
fn shown(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// `git status --porcelain` line by line, or why it could not be read.
type Changed = Result<Vec<String>, String>;

/// Something asked on a thread of its own, so the pane keeps drawing and
/// taking keys until the answer is there.
struct Job<T> {
    got: Arc<Mutex<Option<T>>>,
}

impl<T: Send + 'static> Job<T> {
    fn start(ask: impl FnOnce() -> T + Send + 'static) -> Self {
        let got = Arc::new(Mutex::new(None));
        let put = Arc::clone(&got);
        std::thread::spawn(move || {
            let answer = ask();
            *put.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(answer);
        });
        Self { got }
    }

    fn answer(&self) -> Option<T> {
        self.got
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

/// The project a following pane shows after the shell moved: the smallest
/// one that declares the repository it is in; all of them, never the inferred
/// project, when that repository is in none; and the inferred project where
/// the shell is in no repository at all.
fn followed_project(
    moved_to: Option<&str>,
    members: &[(String, Vec<String>)],
    inferred: Option<&str>,
) -> Option<String> {
    match moved_to {
        Some(name) => project_of(members, name),
        None => inferred.map(str::to_owned),
    }
}

/// The project a repository is shown under when the pane follows the
/// shell: the smallest one that declares it, which says the most about it.
fn project_of(members: &[(String, Vec<String>)], repository: &str) -> Option<String> {
    members
        .iter()
        .filter(|(_, repositories)| repositories.iter().any(|name| name == repository))
        .min_by_key(|(_, repositories)| repositories.len())
        .map(|(name, _)| name.clone())
}

/// The commits each local branch is ahead of the base, from
/// `sykli status --json`. A sykli that is absent or fails gives none: no
/// count is then shown, rather than a nought.
fn ahead_from(status: &serde_json::Value) -> std::collections::HashMap<String, u64> {
    status
        .get("branches")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|branch| {
            Some((
                branch.get("branch")?.as_str()?.to_string(),
                branch.get("ahead")?.as_u64()?,
            ))
        })
        .collect()
}

/// The graphs already asked for, by repository, and the files each rested on.
type Graphs = std::collections::HashMap<String, (Fingerprint, Seen)>;

/// A repository's branches being asked about.
struct Asking {
    name: String,
    files: Fingerprint,
    job: Job<Seen>,
}

impl Asking {
    fn start(name: &str, dir: PathBuf, files: Fingerprint) -> Self {
        Self {
            name: name.to_string(),
            files,
            job: Job::start(move || Seen::read(&dir)),
        }
    }

    fn answer(&self) -> Option<Seen> {
        self.job.answer()
    }
}

/// Everything a frame is drawn from.
struct Scene<'a> {
    pane: &'a Pane,
    folder: &'a str,
    /// `None` until the repositories have been asked about once.
    view: Option<&'a Result<View, String>>,
    facts: Option<&'a tools::Facts>,
    graphs: &'a Graphs,
    /// The repository whose graph is being asked for now.
    asking: Option<&'a str>,
    root: &'a Path,
    here: Option<&'a follow::Here>,
    /// The files not committed where the shell is; `None` while asked.
    changed: Option<&'a Result<Vec<String>, String>>,
    /// The PR context of the branch the shell is on, where it was asked and
    /// answered (WP-13, toimija#333); `None` where there is nothing to say.
    pr: Option<&'a crate::pr::PrContext>,
    turning: Option<char>,
    /// The mark of a gate that is running, a turn further each frame.
    spin: char,
    pulse: u8,
    now: u64,
    width: usize,
    room: usize,
}

impl Scene<'_> {
    fn title(&self) -> String {
        match &self.pane.showing {
            Showing::Graph(name) => name.clone(),
            Showing::Projects | Showing::Relations | Showing::Agents => self
                .pane
                .only
                .clone()
                .unwrap_or_else(|| self.folder.to_string()),
        }
    }

    /// The repository whose graph this view shows, if it shows one.
    fn graph_of(&self) -> Option<String> {
        match &self.pane.showing {
            Showing::Projects => self.pane.picked().map(str::to_string),
            Showing::Graph(name) => Some(name.clone()),
            Showing::Relations | Showing::Agents => None,
        }
    }

    fn repositories(&self) -> Vec<look::Text> {
        let told = |tone: look::Tone, text: String| {
            look::card(
                "REPOSITORIES",
                look::Text::new(),
                vec![look::Text::of(tone, text)],
                self.width,
            )
        };
        match self.view {
            None => told(look::Tone::Dim, "asking git and sykli…".to_string()),
            Some(Ok(view)) => look::repositories(view, self.pane.picked(), self.spin, self.width),
            Some(Err(why)) => told(look::Tone::Warn, format!("not read: {why}")),
        }
    }

    fn seen_view(&self) -> Option<&View> {
        self.view.and_then(|view| view.as_ref().ok())
    }

    /// The graph of the repository picked, where it has been read.
    fn seen_graph(&self) -> Option<look::Picked<'_>> {
        let name = self.pane.picked()?;
        let (_, seen) = self.graphs.get(name)?;
        Some((name, seen.graph.as_ref().ok()?, &seen.gates))
    }

    /// Why the graph of the repository picked, whose reviews and gates say
    /// what needs a person, is not on hand: not asked yet, or not read.
    /// `None` when it is, and when no repository is picked.
    fn graph_gap(&self) -> Option<String> {
        let name = self.pane.picked()?;
        match self.graphs.get(name) {
            None => Some(format!("asking for {name}'s branches…")),
            Some((_, seen)) => seen
                .graph
                .as_ref()
                .err()
                .map(|why| format!("not read: {name}'s branches: {why}")),
        }
    }

    /// The agent sessions of the last day that work in one of these
    /// working copies, by the branch checked out there.
    fn agents_on(&self, copies: &[follow::WorkingCopy]) -> Vec<look::OnBranch> {
        let Some(Ok(agents)) = self.facts.map(|facts| &facts.agents) else {
            return Vec::new();
        };
        let mut sessions: Vec<&tools::Session> = agents.digest.sessions.iter().collect();
        sessions.sort_by(|a, b| b.last_at.cmp(&a.last_at));
        sessions
            .into_iter()
            .filter_map(|session| {
                let cwd = session.cwd.as_deref()?;
                let branch = follow::copy_of(copies, Path::new(cwd))?.branch.clone()?;
                Some(look::OnBranch {
                    branch,
                    agent: session.agent.clone(),
                    age: tools::age(session.last_at.as_deref(), self.now),
                })
            })
            .collect()
    }

    /// The lines under the row of views, and the keys of this view.
    fn body(&self) -> (Vec<look::Text>, look::Text) {
        let facts = self.facts;
        let width = self.width;
        let mut body: Vec<look::Text> = Vec::new();
        // What goes under the graph, which takes the room between.
        let mut below: Vec<look::Text> = Vec::new();
        let keys = match &self.pane.showing {
            Showing::Projects => {
                // The first view is the calm one: a line when something
                // needs a person, the repositories, the files not committed
                // where the shell is when there are any, and the graph.
                // Everything else is a view away.
                if let Some(line) =
                    look::needs_line(self.seen_view(), self.seen_graph(), facts, width)
                {
                    body.push(line);
                    body.push(look::Text::new());
                }
                body.extend(self.repositories());
                if let Some(here) = self.here
                    && self.changed.is_some_and(|changed| {
                        changed.as_ref().map_or(true, |lines| !lines.is_empty())
                    })
                {
                    body.extend(look::you_are_here(
                        &here.repository,
                        here.branch.as_deref(),
                        self.changed,
                        width,
                    ));
                }
                // The open PR of the branch the shell is on, and where it
                // stands (WP-13, toimija#333): the same words the enter
                // packet renders.
                if let Some(pr) = self.pr {
                    body.extend(look::pr_block(pr, width));
                }
                look::keys(key_row(&self.pane.showing))
            }
            Showing::Relations => {
                match self.view {
                    Some(Ok(view)) => body.extend(look::links(view, width)),
                    _ => body.extend(self.repositories()),
                }
                look::keys(key_row(&self.pane.showing))
            }
            Showing::Agents => {
                body.extend(look::tiles(facts, self.pulse, width));
                body.extend(look::needs_you(
                    self.seen_view(),
                    self.seen_graph(),
                    self.graph_gap().as_deref(),
                    facts,
                    width,
                ));
                body.extend(look::totals(facts, width));
                body.extend(look::agents(
                    facts,
                    self.now,
                    usize::MAX,
                    false,
                    self.pulse,
                    width,
                ));
                body.extend(look::knowledge(facts, true, width));
                look::keys(key_row(&self.pane.showing))
            }
            Showing::Graph(_) => look::keys(key_row(&self.pane.showing)),
        };
        // The graph is on screen without a key. In the first view it is the
        // picked repository's and has the room between the repositories and
        // the agents; where that is too little the agents give way. View 2
        // gives it the whole pane.
        if let Some(name) = self.graph_of() {
            let room = self.room.saturating_sub(body.len() + 2);
            if room < below.len() + GRAPH_ROWS {
                below.clear();
            }
            let most = room.saturating_sub(below.len());
            if most >= 2 {
                let seen = self.graphs.get(&name).map(|(_, seen)| seen);
                let branches = match seen.map(|seen| &seen.graph) {
                    Some(Ok(graph)) => look::Branches::Read(graph),
                    Some(Err(why)) => look::Branches::NotRead(why),
                    None => look::Branches::Reading,
                };
                let none = std::collections::HashMap::new();
                let no_gates = std::collections::HashMap::new();
                // While the first answer is awaited the working copies are
                // read here, so a handover shows at once.
                let copies = match seen {
                    Some(seen) => seen.copies.clone(),
                    None => follow::working_copies(&self.root.join(&name)),
                };
                let agents = self.agents_on(&copies);
                let around = look::Around {
                    // The branch the shell has checked out, when this is
                    // its repository.
                    here: self
                        .here
                        .filter(|here| here.repository == name)
                        .and_then(|here| here.branch.as_deref()),
                    turning: self.turning.filter(|_| self.asking == Some(name.as_str())),
                    ahead: seen.map_or(&none, |seen| &seen.ahead),
                    committed: seen.map_or(&none, |seen| seen.committed.as_ref().unwrap_or(&none)),
                    copies: &copies,
                    agents: &agents,
                    gates: seen.map_or(&no_gates, |seen| &seen.gates),
                    spin: self.spin,
                    detail: matches!(self.pane.showing, Showing::Graph(_)),
                    skip: &self.pane.scroll,
                    pulse: self.pulse,
                    now: self.now,
                };
                body.extend(look::graph(&name, branches, &around, most, width));
                // Commit times that could not be read are said under the
                // graph, not shown as branches that never got a commit.
                if let Some(seen) = seen
                    && let Err(why) = &seen.committed
                {
                    body.push(look::Text::of(
                        look::Tone::Warn,
                        format!("not read: {name}'s commit times: {why}"),
                    ));
                }
                // A ref name that could not be represented is said under the
                // graph too, never a lossy key aliased onto another branch.
                if let Some(seen) = seen {
                    for gap in &seen.committed_gaps {
                        body.push(look::Text::of(
                            look::Tone::Warn,
                            format!("not read: {name}'s commit time: {gap}"),
                        ));
                    }
                }
            }
        }
        body.extend(below);
        (body, keys)
    }
}

/// What vessa and ohjaa last said, asked again on a timer by a thread of
/// its own: vessa takes seconds, and the pane must not wait for it.
#[derive(Default)]
struct Tools {
    facts: Arc<Mutex<Option<tools::Facts>>>,
    busy: Arc<AtomicBool>,
    /// Set when an answer came that is not on screen yet.
    arrived: Arc<AtomicBool>,
    asked: Option<Instant>,
}

impl Tools {
    fn due(&self) -> bool {
        self.asked.is_none_or(|at| at.elapsed() >= TOOLS_RECHECK)
    }

    fn ask(&mut self, root: &Path) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.asked = Some(Instant::now());
        let (facts, busy, arrived) = (
            Arc::clone(&self.facts),
            Arc::clone(&self.busy),
            Arc::clone(&self.arrived),
        );
        let root = root.to_path_buf();
        std::thread::spawn(move || {
            let read = tools::Facts::read(&root);
            *facts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(read);
            busy.store(false, Ordering::SeqCst);
            arrived.store(true, Ordering::SeqCst);
        });
    }

    fn facts(&self) -> Option<tools::Facts> {
        self.facts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// The branch the working copy at `top` has checked out now, re-read from
/// the HEAD file. A `git checkout` in place moves no directory, so the pane
/// re-reads the branch on the tick instead of trusting the one it saw when
/// the shell arrived — otherwise it would ask after, and show, the previous
/// branch's PR indefinitely (review round 1, blocking). File reads only.
fn fresh_branch(top: &Path) -> Option<String> {
    crate::work::git_dir_of(top).and_then(|git_dir| crate::work::branch_at(&git_dir))
}

/// The PR answer belongs on screen only while it answers for the branch the
/// shell is on now — including while a previous lookup is still outstanding
/// and the branch has since changed: an answer keyed to another branch or
/// working copy is not displayed (review round 2, look). A silent absence
/// shows nothing, and its key is kept by the caller so a move re-asks at
/// once.
fn pr_on_screen<'a>(
    here: Option<&follow::Here>,
    pr: &'a Option<(PathBuf, String, Option<crate::pr::PrContext>)>,
) -> Option<&'a crate::pr::PrContext> {
    match (here, pr) {
        (Some(here), Some((top, branch, Some(context))))
            if top == &here.top && Some(branch.as_str()) == here.branch.as_deref() =>
        {
            Some(context)
        }
        _ => None,
    }
}

#[cfg(unix)]
fn live(
    root: &Path,
    options: Options,
    members: Vec<(String, Vec<String>)>,
    only: Option<String>,
    start: Option<follow::Here>,
) -> Result<i32> {
    let stop = Arc::new(AtomicBool::new(false));
    let resized = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    signal_hook::flag::register(signal_hook::consts::SIGWINCH, Arc::clone(&resized))?;

    let mut pane = Pane {
        showing: Showing::Projects,
        only,
        projects: members.iter().map(|(name, _)| name.clone()).collect(),
        follows: options.project.is_none() || options.inferred_project,
        repositories: Vec::new(),
        picked: 0,
        scroll: Default::default(),
    };
    let mut memory = Memory::default();
    let mut graphs: Graphs = Graphs::new();
    let mut asking: Option<Asking> = None;
    let mut tools = Tools::default();
    let _screen = screen::enter().context("the terminal could not be prepared")?;
    if options.fit {
        fit_pane();
    }
    let palette = look::Palette::detect();
    let folder = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    // What was last learned of the repositories, and when they were asked.
    let mut shown: Option<Result<View, String>> = None;
    let mut asked: Option<Instant> = None;
    // When the repositories' files were last looked at for movement.
    let mut looked: Option<Instant> = None;
    // Where the shell beside the pane works, and the directory that says so.
    let mut beside: Option<PathBuf> = None;
    let mut here = start;
    // The files not committed where the shell is: for which working copy,
    // the answer, when it was asked, and the asking still under way.
    let mut changed: Option<(PathBuf, Changed)> = None;
    let mut changed_at: Option<Instant> = None;
    let mut changing: Option<(PathBuf, Job<Changed>)> = None;
    // The PR context of the branch the shell is on (WP-13, toimija#333):
    // for which working copy and branch, the answer — `None` inside for a
    // silent absence, whose key is still kept so moving to another branch
    // re-asks at once (review round 1, look) — when it was asked, and the
    // asking still under way. Asked on the tools' two-minute cycle — a
    // bounded read that must never slow the pane — and on a background
    // thread, like the tools themselves.
    let mut pr: Option<(PathBuf, String, Option<crate::pr::PrContext>)> = None;
    let mut pr_at: Option<Instant> = None;
    let mut pr_asking: Option<(PathBuf, String, Job<Option<crate::pr::PrContext>>)> = None;
    // The frame on which news last arrived: a light then crosses the name.
    let mut news: Option<u64> = None;
    let mut frame: u64 = 0;
    let mut stale = true;
    // What a click on each line of the body drawn last means.
    let mut hits: Vec<Option<look::Tag>> = Vec::new();
    // What a click last did, said for a few seconds where the marks are
    // explained.
    let mut notice: Option<(String, Instant)> = None;

    while !stop.load(Ordering::Relaxed) && !screen::gone() {
        frame += 1;
        let mut redraw = false;
        if tools.due() {
            tools.ask(root);
        }
        if tools.arrived.swap(false, Ordering::SeqCst) {
            news = Some(frame);
            redraw = true;
        }
        if resized.swap(false, Ordering::Relaxed) {
            redraw = true;
        }
        if let Some(answer) = asking.as_ref().and_then(Asking::answer) {
            if let Some(done) = asking.take() {
                graphs.insert(done.name, (done.files, answer));
            }
            news = Some(frame);
            redraw = true;
        }
        // The shell moved to another directory: show the repository it is in.
        let mut moved_to: Option<String> = None;
        if let Some(shell) = options.follow {
            let now = follow::cwd_of(shell);
            if now != beside {
                here = now.as_deref().and_then(|dir| follow::here(root, dir));
                moved_to = here.as_ref().map(|here| here.repository.clone());
                beside = now;
                redraw = true;
                changed_at = None;
                // Without --project the project shown is the one the shell
                // is working in, or all of them where it is in none. A pane
                // opened from a session at the workspace root keeps that
                // session's project while the shell is in no repository.
                pane.follows = options.project.is_none() || options.inferred_project;
                if pane.follows {
                    let inferred = options
                        .inferred_project
                        .then_some(options.project.as_deref())
                        .flatten();
                    let project = followed_project(moved_to.as_deref(), &members, inferred);
                    if project != pane.only {
                        pane.only = project;
                        stale = true;
                    }
                }
            }
        }
        // The repositories are asked about when their files moved, and on a
        // slow timer for uncommitted edits, which move no file git keeps.
        if looked.is_none_or(|at| at.elapsed() >= TICK) {
            looked = Some(Instant::now());
            if asked.is_none_or(|at| at.elapsed() >= BUSY_RECHECK) || memory.moved(root) {
                stale = true;
            }
            // The branch the shell has checked out is re-read from the HEAD
            // file on the tick, not only when the shell changes directory: a
            // `git checkout` in place moves no directory, and a pane that
            // kept the old branch would ask after — and show — the previous
            // branch's PR indefinitely (review round 1, blocking). File
            // reads only; no process is started.
            if let Some(here) = &mut here {
                let fresh = fresh_branch(&here.top);
                if fresh != here.branch {
                    here.branch = fresh;
                    redraw = true;
                }
            }
        }
        // The files not committed where the shell is are asked for when it
        // moves, when the repository's files move, and every so often, as
        // an edit moves no file git keeps.
        if let Some((top, job)) = &changing
            && let Some(answer) = job.answer()
        {
            changed = Some((top.clone(), answer));
            changing = None;
            redraw = true;
        }
        match &here {
            Some(here) => {
                if changed.as_ref().is_some_and(|(top, _)| *top != here.top) {
                    changed = None;
                }
                let due = changed_at.is_none_or(|at| at.elapsed() >= BUSY_RECHECK);
                if changing.is_none() && (due || stale) {
                    let top = here.top.clone();
                    changed_at = Some(Instant::now());
                    changing = Some((
                        top.clone(),
                        Job::start(move || changed_in(&crate::command::BoundedCommandRunner, &top)),
                    ));
                }
            }
            None => changed = None,
        }
        // The PR context of the branch the shell is on is asked on the
        // tools' two-minute cycle (WP-13, toimija#333): a push or a review
        // moves no file here, so the timer — not the fingerprints — says
        // when to ask again. The read runs on a background thread through
        // the bounded runner; the pane never waits for it, and a `gh` that
        // hangs is killed at the deadline and said unknown.
        if let Some((top, branch, job)) = &pr_asking
            && let Some(answer) = job.answer()
        {
            // The key is kept even for a silent absence, so a shell that
            // moves to another branch or repository re-asks at once instead
            // of waiting out the two-minute timer (review round 1, look).
            pr = Some((top.clone(), branch.clone(), answer));
            pr_asking = None;
            redraw = true;
        }
        match &here {
            Some(here) => match &here.branch {
                Some(branch) => {
                    let same = |top: &PathBuf, known: &String| top == &here.top && known == branch;
                    let moved = pr.as_ref().is_some_and(|(top, known, _)| !same(top, known))
                        || pr_asking
                            .as_ref()
                            .is_some_and(|(top, known, _)| !same(top, known));
                    if moved {
                        pr = None;
                        pr_asking = None;
                        pr_at = None;
                    }
                    let due = pr_at.is_none_or(|at| at.elapsed() >= TOOLS_RECHECK);
                    if pr_asking.is_none() && due {
                        let top = here.top.clone();
                        let asked = branch.clone();
                        pr_at = Some(Instant::now());
                        pr_asking = Some((
                            top.clone(),
                            asked.clone(),
                            Job::start(move || {
                                let runner = crate::command::BoundedCommandRunner;
                                match crate::git::discover(&runner, &top) {
                                    Ok(worktree) => {
                                        crate::pr::context(&runner, &worktree, Some(&asked))
                                    }
                                    Err(error) => Some(crate::pr::PrContext::Unknown(format!(
                                        "the worktree could not be read: {error}"
                                    ))),
                                }
                            }),
                        ));
                    }
                }
                // A detached HEAD is no branch: no PR head to ask about.
                None => {
                    pr = None;
                    pr_at = None;
                }
            },
            None => {
                pr = None;
                pr_at = None;
            }
        }
        let facts = tools.facts();
        let lively = facts
            .as_ref()
            .and_then(|facts| facts.agents.as_ref().ok())
            .is_some_and(|agents| !agents.digest.live.is_empty());
        let busy = asking.is_some() || changing.is_some() || tools.busy.load(Ordering::SeqCst);
        let lit = news.is_some_and(|at| frame - at < 8);
        if notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(6))
        {
            notice = None;
            redraw = true;
        }
        // A gate that is running turns its mark.
        let gating = graphs.values().any(|(_, seen)| seen.gating())
            || shown
                .as_ref()
                .and_then(|view| view.as_ref().ok())
                .is_some_and(|view| {
                    view.projects
                        .iter()
                        .flat_map(|project| &project.repositories)
                        .any(|row| row.proof.as_deref() == Some("pending"))
                });
        let moving = lively || busy || lit || gating || notice.is_some();

        if !stale && !redraw {
            let wait = if moving { FRAME } else { TICK };
            let asks = match screen::read_key(wait) {
                // A click on the row of views goes to that view; on a
                // repository it picks it; on a branch a working copy has
                // checked out it takes the shell there.
                Some(screen::Key::Click { column, row: 2 }) => {
                    look::tab_at(pane.showing.number(), column.saturating_sub(1))
                        .map(|view| pane.press(screen::Key::Char(b'1' + view as u8)))
                }
                Some(screen::Key::Click { row, .. }) => {
                    match row
                        .checked_sub(4)
                        .and_then(|at| hits.get(at))
                        .cloned()
                        .flatten()
                    {
                        Some(look::Tag::Repository(name)) => pane
                            .repositories
                            .iter()
                            .position(|known| *known == name)
                            .map(|at| {
                                pane.picked = at;
                                pane.scroll.set(0);
                                Asks::Draw
                            }),
                        Some(look::Tag::Branch(branch)) => {
                            let shown = match &pane.showing {
                                Showing::Graph(name) => Some(name.clone()),
                                _ => pane.picked().map(str::to_string),
                            };
                            let copies = shown
                                .and_then(|name| graphs.get(&name))
                                .map(|(_, seen)| seen.copies.as_slice())
                                .unwrap_or_default();
                            let said =
                                jump(copies, &branch, options.follow, options.beside.as_deref());
                            notice = Some((said, Instant::now()));
                            Some(Asks::Draw)
                        }
                        None => None,
                    }
                }
                Some(key) => Some(pane.press(key)),
                None => None,
            };
            match asks {
                Some(Asks::Quit) => return Ok(0),
                Some(Asks::Again) => {
                    memory.clear();
                    graphs.clear();
                    tools.asked = None;
                    changed_at = None;
                    stale = true;
                    continue;
                }
                Some(Asks::Draw) => {}
                Some(Asks::Nothing) | None if !moving => continue,
                Some(Asks::Nothing) | None => {}
            }
        }

        let (columns, rows) = screen::size().unwrap_or((usize::from(PANE_COLUMNS), 40));
        let width = options.width.unwrap_or(columns).min(columns);
        // A turn of the mark each frame, and a slow swell of the live marks.
        let turning = busy.then(|| TURNING[(frame % 10) as usize]);
        let swell = frame % 14;
        let pulse = if swell < 8 { swell } else { 14 - swell } as u8;
        let sweep = news
            .map(|at| (frame - at) as usize)
            .filter(|letter| *letter < 7);
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|since| since.as_secs())
            .unwrap_or(0);
        // The PR answer belongs on screen only while it answers for the
        // branch the shell is on now (WP-13, toimija#333).
        let pr_here = pr_on_screen(here.as_ref(), &pr);
        macro_rules! scene {
            () => {
                Scene {
                    pane: &pane,
                    folder: &folder,
                    view: shown.as_ref(),
                    facts: facts.as_ref(),
                    graphs: &graphs,
                    asking: asking.as_ref().map(|asking| asking.name.as_str()),
                    root,
                    here: here.as_ref(),
                    changed: changed.as_ref().map(|(_, lines)| lines),
                    pr: pr_here,
                    turning,
                    spin: TURNING[(frame % 10) as usize],
                    pulse,
                    now,
                    width,
                    room: rows.saturating_sub(FRAME_ROWS),
                }
            };
        }

        if stale {
            if shown.is_none() {
                // The first answer takes seconds: show the frame it will fill.
                let scene = scene!();
                let (body, keys) = scene.body();
                draw(
                    &scene.title(),
                    pane.showing.number(),
                    &body,
                    &keys,
                    None,
                    None,
                    Some(TURNING[0]),
                    None,
                    width,
                    rows,
                    palette,
                )?;
            }
            // Every child this refresh spawns goes through the bounded
            // runner (TOI-004, issue #328): the workspace packet's git reads
            // and the per-repository asks alike. One-shot renders
            // (`side --once`, `graph --project`) keep their own runner.
            let view = memory.view(
                &crate::command::BoundedCommandRunner,
                root,
                pane.only.as_deref(),
                Instant::now(),
                &mut |names| project::ask_many(root, names, &crate::command::BoundedCommandRunner),
            );
            if let Ok(view) = &view {
                let mut names: Vec<String> = Vec::new();
                for row in view.projects.iter().flat_map(|p| &p.repositories) {
                    if row.present && !names.contains(&row.name) {
                        names.push(row.name.clone());
                    }
                }
                pane.repositories = names;
                pane.picked = pane.picked.min(pane.repositories.len().saturating_sub(1));
            }
            shown = Some(view.map_err(|error| format!("{error:#}")));
            asked = Some(Instant::now());
            stale = false;
            // The shell's repository is picked once the names are known.
            if moved_to.is_none() && frame == 1 {
                moved_to = here.as_ref().map(|here| here.repository.clone());
            }
        }
        if let Some(at) =
            moved_to.and_then(|name| pane.repositories.iter().position(|n| *n == name))
        {
            pane.picked = at;
        }

        // A graph whose repository's files moved is asked for again, one at
        // a time, on a thread of its own; the one on screen stays meanwhile.
        if let Some(name) = pane.graph_wanted() {
            let dir = root.join(&name);
            let files = fingerprint(&dir);
            // A graph with a gate running is read again soon, to follow the
            // task it is on and to notice one that was killed.
            let fresh = graphs.get(&name).is_some_and(|(at, seen)| {
                *at == files && !(seen.gating() && seen.at.elapsed() >= BUSY_RECHECK)
            });
            if !fresh && asking.is_none() {
                asking = Some(Asking::start(&name, dir, files));
            }
        }
        let scene = scene!();
        let (body, keys) = scene.body();
        let title = scene.title();
        hits = body.iter().map(|line| line.tag().cloned()).collect();
        draw(
            &title,
            pane.showing.number(),
            &body,
            &keys,
            notice.as_ref().map(|(said, _)| said.as_str()),
            facts
                .as_ref()
                .and_then(|facts| facts.agents.as_ref().ok())
                .map(|agents| (agents.digest.live.len(), pulse)),
            turning.or(asking.as_ref().map(|_| TURNING[(frame % 10) as usize])),
            sweep,
            width,
            rows,
            palette,
        )?;
    }
    Ok(0)
}

/// The rows of a frame that are not its body: the name, the views and a
/// blank above; what the marks mean and the keys below.
const FRAME_ROWS: usize = 5;
/// The least rows the graph is given before the agents under it give way.
const GRAPH_ROWS: usize = 10;

/// Narrow this pane to [`PANE_COLUMNS`] by asking Ghostty to move the
/// divider. Ghostty sizes splits in pixels and does not say which way a
/// direction moves this pane, so each step is measured and the next one
/// corrected: a wrong direction is turned round, a wrong scale is rescaled.
/// Any failure leaves the pane as it is.
#[cfg(target_os = "macos")]
fn fit_pane() {
    let Some(tty) = own_tty() else { return };
    if std::env::var("TERM_PROGRAM").as_deref() != Ok("ghostty") {
        return;
    }
    let want = usize::from(PANE_COLUMNS);
    let mut narrower = "right";
    let mut wider = "left";
    let mut scale = 1.0_f64;
    for _ in 0..5 {
        let Some((columns, pixels)) = screen::columns_and_pixels() else {
            return;
        };
        if columns.abs_diff(want) <= 1 || pixels == 0 {
            return;
        }
        let cell = pixels as f64 / columns as f64;
        let amount = (columns.abs_diff(want) as f64 * cell * scale)
            .round()
            .max(1.0) as u64;
        let direction = if columns > want { narrower } else { wider };
        let script = format!(
            "tell application \"Ghostty\" to perform action {} on (first terminal whose tty is {})",
            applescript_string(&format!("resize_split:{direction},{amount}")),
            applescript_string(&tty),
        );
        // Bounded like every side-pane tool child (TOI-004, issue #328):
        // any failure, the deadline among them, leaves the pane as it is.
        let mut asked = std::process::Command::new("osascript");
        asked.args(["-e", &script]);
        let ran = crate::graph::bounded_tool_output(
            &mut asked,
            crate::graph::TOOL_DEADLINE,
            crate::graph::TOOL_OUTPUT_CAP,
        );
        if !ran.is_ok_and(|output| output.status.success()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
        let Some((after, _)) = screen::columns_and_pixels() else {
            return;
        };
        if after == columns {
            return;
        }
        let meant_narrower = columns > want;
        if (after < columns) != meant_narrower {
            std::mem::swap(&mut narrower, &mut wider);
        } else {
            let moved = columns.abs_diff(after) as f64;
            let asked = columns.abs_diff(want) as f64;
            scale = (scale * asked / moved).clamp(0.2, 5.0);
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn fit_pane() {}

/// After every project, each in turn, then every project again.
fn next_project(names: &[String], now: Option<&str>) -> Option<String> {
    match now {
        None => names.first().cloned(),
        Some(current) => names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(current))
            .and_then(|at| names.get(at + 1))
            .cloned(),
    }
}

/// One frame as the bytes written for it, inside the terminal's
/// synchronized-output marks so a half-drawn frame is never shown.
///
/// A row is cleared before it is written, never after. A line as wide as
/// the pane leaves the cursor on its last column, and a terminal asked
/// there to erase to the end of the row erases that column: Ghostty did,
/// and every card lost its right edge.
#[allow(clippy::too_many_arguments)]
fn frame_of(
    title: &str,
    clock: &str,
    on: usize,
    body: &[look::Text],
    keys: &look::Text,
    notice: Option<&str>,
    live: Option<(usize, u8)>,
    turning: Option<char>,
    sweep: Option<usize>,
    width: usize,
    rows: usize,
    palette: look::Palette,
) -> String {
    let room = rows.saturating_sub(FRAME_ROWS);
    let mut frame = String::from("\x1b[?2026h\x1b[H");
    let mut line = |text: look::Text| {
        frame.push_str("\x1b[K");
        frame.push_str(&text.fit(width).ansi(palette));
        frame.push_str("\r\n");
    };
    line(look::header(title, clock, live, turning, sweep, width));
    line(look::tabs(on));
    line(look::Text::new());
    for text in body.iter().take(room) {
        line(text.clone());
    }
    frame.push_str("\x1b[J");
    // The last two rows: what the marks mean, and the keys.
    let above_keys = match notice {
        Some(said) => look::Text::of(look::Tone::Accent, "▸ ").add(look::Tone::Plain, said),
        None => look::legend(),
    };
    frame.push_str(&format!("\x1b[{};1H\x1b[K", rows.saturating_sub(1)));
    frame.push_str(&above_keys.fit(width).ansi(palette));
    frame.push_str(&format!("\x1b[{rows};1H\x1b[K"));
    frame.push_str(&keys.clone().fit(width).ansi(palette));
    frame.push_str("\x1b[?2026l");
    frame
}

/// Draw one frame.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn draw(
    title: &str,
    on: usize,
    body: &[look::Text],
    keys: &look::Text,
    notice: Option<&str>,
    live: Option<(usize, u8)>,
    turning: Option<char>,
    sweep: Option<usize>,
    width: usize,
    rows: usize,
    palette: look::Palette,
) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    let clock = format!("{:02}:{:02} UTC", now % 86_400 / 3_600, now % 3_600 / 60);
    let frame = frame_of(
        title, &clock, on, body, keys, notice, live, turning, sweep, width, rows, palette,
    );
    let mut out = std::io::stdout().lock();
    out.write_all(frame.as_bytes())?;
    out.flush()?;
    Ok(())
}

/// The programs that type `line` and Enter into the terminal `beside`
/// names, or `None` when it names none this knows.
fn typing(beside: &str, line: &str) -> Option<Vec<(String, Vec<String>)>> {
    let words = |words: &[&str]| {
        words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>()
    };
    if let Some(pane) = beside.strip_prefix("tmux:") {
        return Some(vec![
            (
                "tmux".to_string(),
                words(&["send-keys", "-t", pane, "-l", line]),
            ),
            (
                "tmux".to_string(),
                words(&["send-keys", "-t", pane, "Enter"]),
            ),
        ]);
    }
    if let Some(tty) = beside.strip_prefix("ghostty:") {
        let script = format!(
            "tell application \"Ghostty\"\n\
             set shell to first terminal whose tty is {}\n\
             input text {} to shell\n\
             send key \"enter\" to shell\n\
             end tell",
            applescript_string(tty),
            applescript_string(line),
        );
        return Some(vec![("osascript".to_string(), words(&["-e", &script]))]);
    }
    None
}

/// Take the shell beside the pane to the working copy that has `branch`
/// checked out, by typing `cd` there; and say in a line what was done. It
/// types only into a shell that is waiting at its prompt.
fn jump(
    copies: &[follow::WorkingCopy],
    branch: &str,
    shell: Option<u32>,
    beside: Option<&str>,
) -> String {
    let Some(copy) = copies
        .iter()
        .find(|copy| copy.branch.as_deref() == Some(branch))
    else {
        return format!("no working copy has {branch}");
    };
    let line = format!("cd {}", shell_quote(&copy.dir.display().to_string()));
    let (Some(shell), Some(beside)) = (shell, beside) else {
        return format!("not opened by --open: {line}");
    };
    match follow::at_prompt(shell) {
        Some(true) => {}
        Some(false) => return "your shell is busy: nothing typed".to_string(),
        None => return "cannot tell if your shell is free".to_string(),
    }
    let Some(programs) = typing(beside, &line) else {
        return format!("cannot type there: {line}");
    };
    for (program, arguments) in programs {
        // Bounded like every side-pane tool child (TOI-004, issue #328).
        let mut asked = std::process::Command::new(&program);
        asked.args(&arguments);
        let ran = crate::graph::bounded_tool_output(
            &mut asked,
            crate::graph::TOOL_DEADLINE,
            crate::graph::TOOL_OUTPUT_CAP,
        );
        if !ran.is_ok_and(|output| output.status.success()) {
            return format!("{program} could not type: {line}");
        }
    }
    let name = copy
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("typed: cd …/{name}")
}

/// The terminal an external Ghostty shortcut was invoked beside.
pub struct FocusedTerminal {
    pub tty: String,
    pub cwd: PathBuf,
    pub pid: u32,
}

#[cfg(target_os = "macos")]
const FOCUSED_GHOSTTY: &str = r#"
if application "Ghostty" is not running then error "Open Ghostty to toggle the work graph."
tell application "Ghostty"
    if not frontmost then error "Focus the Ghostty terminal for the work graph."
    set here to focused terminal of selected tab of front window
    return (tty of here) & linefeed & (pid of here) & linefeed & (working directory of here)
end tell
"#;

pub fn focused_ghostty() -> Result<FocusedTerminal> {
    #[cfg(target_os = "macos")]
    {
        // WP-08B TOI-004 (issue #328): bounded like every side-pane tool
        // child — a Ghostty that does not answer is killed at the deadline
        // and said, never a hang.
        let mut asked = std::process::Command::new("osascript");
        asked.args(["-e", FOCUSED_GHOSTTY]);
        let result = crate::graph::bounded_tool_output(
            &mut asked,
            crate::graph::TOOL_DEADLINE,
            crate::graph::TOOL_OUTPUT_CAP,
        )
        .map_err(|failed| match failed {
            crate::graph::ToolFailed::NotFound => anyhow::anyhow!(
                "could not ask Ghostty for its focused terminal: osascript is not installed"
            ),
            crate::graph::ToolFailed::Said(reason) => {
                anyhow::anyhow!("could not ask Ghostty for its focused terminal: {reason}")
            }
        })?;
        anyhow::ensure!(
            result.status.success(),
            "could not get the focused Ghostty terminal: {}",
            String::from_utf8_lossy(&result.stderr).trim_end()
        );
        let output = String::from_utf8(result.stdout).context("Ghostty returned non-UTF-8 text")?;
        let (tty, tail) = output
            .strip_suffix('\n')
            .unwrap_or(&output)
            .split_once('\n')
            .context("Ghostty did not return a terminal and directory")?;
        let (pid, cwd) = tail
            .split_once('\n')
            .context("Ghostty did not return a process and directory")?;
        anyhow::ensure!(
            tty.starts_with("/dev/") && Path::new(cwd).is_absolute(),
            "Ghostty did not return a terminal and absolute working directory"
        );
        Ok(FocusedTerminal {
            tty: tty.to_owned(),
            cwd: PathBuf::from(cwd),
            pid: pid
                .parse()
                .context("Ghostty did not return a valid process ID")?,
        })
    }
    #[cfg(not(target_os = "macos"))]
    anyhow::bail!("--focused needs Ghostty on macOS")
}

/// How `side --open` would open the pane here, as a program and its
/// arguments, or the reason it cannot.
#[cfg(test)]
pub fn opener(
    exe: &Path,
    cwd: &Path,
    project: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
    tty: Option<&str>,
    shell: Option<u32>,
) -> std::result::Result<(String, Vec<String>), String> {
    opener_with(exe, cwd, project, false, env, tty, shell)
}

/// As `opener` above, with `inferred` saying the project came from the
/// session that opened the pane rather than from a person: the pane it starts
/// is told so, and keeps following a shell, with that project as the fallback.
pub fn opener_with(
    exe: &Path,
    cwd: &Path,
    project: Option<&str>,
    inferred: bool,
    env: &dyn Fn(&str) -> Option<String>,
    tty: Option<&str>,
    shell: Option<u32>,
) -> std::result::Result<(String, Vec<String>), String> {
    let mut side = vec![exe.display().to_string(), "side".to_string()];
    if let Some(project) = project {
        side.push("--project".to_string());
        side.push(project.to_string());
    }
    // What a person is told to run is the command as they would type it;
    // the pane this opens is also told which shell to follow.
    let typed = side
        .iter()
        .map(|word| shell_quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    if inferred {
        side.push("--inferred-project".to_string());
    }
    if let Some(shell) = shell {
        side.push("--follow".to_string());
        side.push(shell.to_string());
    }
    let in_tmux = env("TMUX").is_some_and(|value| !value.is_empty());
    let in_ghostty = cfg!(target_os = "macos") && env("TERM_PROGRAM").as_deref() == Some("ghostty");
    let beside = if in_tmux {
        env("TMUX_PANE").map(|pane| format!("tmux:{pane}"))
    } else if in_ghostty {
        tty.map(|tty| format!("ghostty:{tty}"))
    } else {
        None
    };
    if let Some(beside) = beside {
        side.push("--beside".to_string());
        side.push(beside);
    }
    let shell_line = side
        .iter()
        .map(|word| shell_quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    if env("TMUX").is_some_and(|value| !value.is_empty()) {
        // A pane of this window titled as the view titles itself is the
        // view: close it. Otherwise open one, keeping focus where it is.
        let script = format!(
            "pane=$(tmux list-panes -F '#{{pane_id}} #{{pane_title}}' | sed -n 's/ {PANE_TITLE}$//p' | head -1)\n\
             if [ -n \"$pane\" ]; then tmux kill-pane -t \"$pane\"\n\
             else tmux split-window -h -d -l {PANE_COLUMNS} -c {} {}\nfi",
            shell_quote(&cwd.display().to_string()),
            shell_quote(&shell_line),
        );
        return Ok(("sh".to_string(), vec!["-c".to_string(), script]));
    }
    if cfg!(target_os = "macos") && env("TERM_PROGRAM").as_deref() == Some("ghostty") {
        // The pane goes beside the terminal this was typed in, found by its
        // device. Without one there is no telling which window is meant, and
        // the front one may be another: refuse rather than guess.
        let Some(tty) = tty else {
            return Err(format!(
                "this was not run from a terminal, so there is no telling which Ghostty \
                 window is meant. Run it in the terminal the pane should sit beside:\n  \
                 {typed} --open"
            ));
        };
        // In the tab this terminal is in, a pane titled as the view titles
        // itself is the view: close it. Otherwise open one beside this
        // terminal and give the focus back. Closing asks the view to quit
        // first, as its `q` key does: Ghostty can take a pane away without
        // ending the program in it.
        let script = format!(
            "tell application \"Ghostty\"\n\
             set here to first terminal whose tty is {tty}\n\
             set panes to {{}}\n\
             repeat with w in windows\n\
             repeat with t in tabs of w\n\
             if (tty of terminals of t) contains {tty} then\n\
             set panes to panes & (terminals of t whose name is {title})\n\
             end if\n\
             end repeat\n\
             end repeat\n\
             if (count of panes) > 0 then\n\
             repeat with pane in panes\n\
             try\n\
             input text \"q\" to pane\n\
             end try\n\
             end repeat\n\
             delay 0.4\n\
             repeat with pane in panes\n\
             try\n\
             close pane\n\
             end try\n\
             end repeat\n\
             else\n\
             set cfg to new surface configuration\n\
             set command of cfg to {command}\n\
             set initial working directory of cfg to {folder}\n\
             split here direction right with configuration cfg\n\
             focus here\n\
             end if\n\
             end tell",
            tty = applescript_string(tty),
            title = applescript_string(PANE_TITLE),
            command = applescript_string(&match env("PATH") {
                // Ghostty starts a pane's command without the shell's
                // profile, so without the PATH that finds sykli, vessa and
                // ohjaa: the pane is given the one this shell has.
                Some(path) => {
                    format!(
                        "/usr/bin/env PATH={} {shell_line} --fit",
                        shell_quote(&path)
                    )
                }
                None => format!("{shell_line} --fit"),
            }),
            folder = applescript_string(&cwd.display().to_string()),
        );
        return Ok(("osascript".to_string(), vec!["-e".to_string(), script]));
    }
    Err(format!(
        "this terminal cannot be asked for a pane from here. Open a split yourself and run:\n  \
         {typed}\n\
         In Ghostty, a key can do it; add to its config:\n  \
         keybind = super+shift+b=new_split:right"
    ))
}

/// The device of the terminal this process was started in, when it has one.
#[cfg(unix)]
pub fn own_tty() -> Option<String> {
    [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO]
        .into_iter()
        .find_map(|descriptor| {
            // SAFETY: ttyname returns null or a C string that is copied at once.
            unsafe {
                let name = libc::ttyname(descriptor);
                (!name.is_null()).then(|| {
                    std::ffi::CStr::from_ptr(name)
                        .to_string_lossy()
                        .into_owned()
                })
            }
        })
}

#[cfg(not(unix))]
pub fn own_tty() -> Option<String> {
    None
}

/// `word` as one word of a POSIX shell line.
pub(crate) fn shell_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:".contains(c));
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// `text` as an AppleScript string literal.
fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review round 2 (look): the in-place checkout fix needs a regression
    /// test — a branch change while a previous PR lookup is outstanding must
    /// be reflected: the fresh read names the new branch, and an answer
    /// keyed to the old branch is not displayed for it.
    #[test]
    fn a_branch_switch_in_place_is_reflected_and_a_stale_pr_answer_is_not_shown() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path();
        // A working copy fabricated from files, no git process: .git/HEAD
        // names the branch, as a real checkout's does.
        let git_dir = top.join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let head = git_dir.join("HEAD");
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
        assert_eq!(fresh_branch(top).as_deref(), Some("main"));
        // The checkout switches branch in place: the directory does not move.
        std::fs::write(&head, "ref: refs/heads/other\n").unwrap();
        assert_eq!(fresh_branch(top).as_deref(), Some("other"));
        // A detached HEAD names no branch.
        std::fs::write(&head, "2b21aad4601c3ab24ea0e43f346890f49455d315\n").unwrap();
        assert_eq!(fresh_branch(top), None);

        // An answer keyed to the branch the shell has left is not displayed
        // for the branch it is on now, even while that lookup was the one
        // outstanding; the answer for the current branch is.
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
        let here = follow::Here {
            repository: "repo".to_string(),
            top: top.to_path_buf(),
            branch: Some("main".to_string()),
        };
        let context = crate::pr::PrContext::Unknown("gh failed".to_string());
        let stale = Some((
            top.to_path_buf(),
            "other".to_string(),
            Some(context.clone()),
        ));
        assert!(pr_on_screen(Some(&here), &stale).is_none());
        let current = Some((top.to_path_buf(), "main".to_string(), Some(context.clone())));
        assert_eq!(pr_on_screen(Some(&here), &current), Some(&context));
        // A silent absence shows nothing, and no here means nothing shown.
        let absent = Some((top.to_path_buf(), "main".to_string(), None));
        assert!(pr_on_screen(Some(&here), &absent).is_none());
        assert!(pr_on_screen(None, &current).is_none());
    }

    /// A path or pattern from a landing workflow or an approval reaches a
    /// person or an agent only escaped: a filename with a newline and a
    /// terminal escape is walked through the packet, the launch prompt,
    /// the graph's text and side's NEEDS YOU, and forges no line and no
    /// escape in any of them.
    #[test]
    fn a_control_character_path_forges_nothing_in_any_view() {
        let forged = "docs/a\n## Forged\u{1b}[2J";
        // `[` is refused in a pattern; another escape, then.
        let pattern = "x\n## Forged pattern\u{1b}c";
        let shown = |view: &str, text: &str| {
            assert!(
                !text
                    .lines()
                    .any(|line| line.trim_start().starts_with("## Forged")),
                "{view}: {text}"
            );
            assert!(!text.contains('\u{1b}'), "{view}: {text:?}");
            assert!(text.contains("docs/a\\n## Forged"), "{view}: {text}");
        };

        // The packet, and the launch prompt that carries it.
        let mut land = crate::land::Landing::read(Some(&serde_json::json!({
            "person": ["docs/**", pattern],
        })));
        land.judge(vec![std::path::PathBuf::from(forged)], None);
        let plan = crate::validate::ValidationPlan {
            source: crate::validate::ValidationSource::Sykli,
            gate: Some(crate::validate::DeclaredGate {
                contract: "sykli.json".to_string(),
                command: "sykli run".to_string(),
                tasks: Vec::new(),
                review: Some("sykli review".to_string()),
                land: Some(land),
            }),
            focused: Vec::new(),
            fast: Vec::new(),
            strict: Vec::new(),
            full: Vec::new(),
            privileged: Vec::new(),
            notes: Vec::new(),
        };
        let packet = crate::render::render_validation_plan(&plan);
        shown("packet", &packet);
        assert!(packet.contains("x\\n## Forged pattern"), "{packet}");
        let prompt = crate::adapters::agents::compose_launch_prompt(
            "claude",
            &packet,
            None,
            &crate::adapters::harness::Harnesses::builtin(),
        )
        .expect("claude takes a launch prompt");
        shown("launch prompt", &prompt);

        // The graph's text and side's NEEDS YOU, from what sykli says.
        let graph = crate::graph::Graph {
            schema: "toimija-graph.v1",
            base: Some("origin/main".to_string()),
            lines: vec![crate::graph::Line::Tip {
                graph: "* ".to_string(),
                tip: crate::graph::Tip {
                    commit: "abcdef0123".to_string(),
                    branches: vec!["feat/x".to_string()],
                    subject: String::new(),
                    proof: crate::graph::Proof::Passed,
                    review: crate::graph::Review::None,
                    sessions: Vec::new(),
                    approval: Some(crate::graph::Approval {
                        state: "needed".to_string(),
                        waits: vec![forged.to_string()],
                    }),
                },
            }],
            warnings: Vec::new(),
        };
        shown("graph", &crate::graph::render_text(&graph));
        let gates = std::collections::HashMap::new();
        let card = look::needs_you(None, Some(("toimija", &graph, &gates)), None, None, 200)
            .iter()
            .map(look::Text::plain)
            .collect::<Vec<_>>()
            .join("\n");
        shown("NEEDS YOU", &card);
    }

    /// Where the shell is, Toimija's and sykli's own files are not listed as
    /// work not committed, as the packet does not count them: only
    /// `.toimija/repo.yaml` is.
    #[test]
    fn here_lists_the_repository_s_work_and_not_tool_state() {
        let porcelain = [
            "?? .toimija/sessions/1-1/session.json",
            "?? .sykli/r.json",
            " M .toimija/repo.yaml",
            " M src/side.rs",
            "R  .sykli/new.rs",
            "old.rs",
            "R  src/b.rs",
            ".sykli/a",
            "?? a b/.toimija/x",
            "?? .toimija.md",
            "?? a -> .sykli/file",
            "",
        ]
        .join("\0");
        let porcelain = porcelain.as_bytes();
        assert_eq!(
            work_lines(porcelain),
            [
                " M .toimija/repo.yaml",
                " M src/side.rs",
                "R  .sykli/a -> src/b.rs",
                "?? a b/.toimija/x",
                "?? .toimija.md",
                "?? a -> .sykli/file",
            ]
        );
    }

    /// A file name is shown, never obeyed: control characters in it (a
    /// newline, an escape sequence) are written as escapes, so no name can
    /// move the cursor, colour the pane or break its lines.
    #[test]
    fn here_shows_a_file_name_s_control_characters_as_escapes() {
        let lines = work_lines(b"?? a\x1b[2Jb\nc\tz.rs\0R  new\x07.rs\0old\r.rs\0");
        assert_eq!(
            lines,
            ["?? a\\u{1b}[2Jb\\nc\\tz.rs", "R  old\\r.rs -> new\\u{7}.rs"]
        );
        assert!(
            lines.iter().all(|line| !line.chars().any(char::is_control)),
            "{lines:?}"
        );
    }

    /// HERE asks git as the packet does: every untracked file on its own, so
    /// an untracked `.toimija/repo.yaml` is work though the rest of
    /// `.toimija/` is not, and a file whose name holds ` -> ` is no rename.
    #[test]
    fn here_reads_git_as_the_packet_does() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(top)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", top)
                .status();
            assert!(status.is_ok_and(|status| status.success()), "git {args:?}");
        };
        git(&["init", "-q"]);
        for (path, text) in [
            (".toimija/repo.yaml", "repo:\n  name: x\n"),
            (".toimija/sessions/1-1/session.json", "{}"),
            (".sykli/receipt.json", "{}"),
            ("a -> .sykli/file", "an ordinary file"),
        ] {
            std::fs::create_dir_all(top.join(path).parent().unwrap()).unwrap();
            std::fs::write(top.join(path), text).unwrap();
        }
        let mut lines = changed_in(&crate::command::ProcessCommandRunner, top).unwrap();
        lines.sort();
        assert_eq!(lines, ["?? .toimija/repo.yaml", "?? a -> .sykli/file"]);
    }

    /// The pane reads a working copy beside an agent that may be committing:
    /// its `git status` must not take the index lock to refresh the index,
    /// as `enter` and `graph` do not.
    #[test]
    fn the_changed_files_are_read_without_taking_an_optional_lock() {
        struct Recording(std::cell::RefCell<Vec<Vec<String>>>);
        impl CommandRunner for Recording {
            fn run(
                &self,
                _cwd: &Path,
                program: &str,
                args: &[&str],
            ) -> std::io::Result<crate::command::CommandOutput> {
                let mut argv = vec![program.to_string()];
                argv.extend(args.iter().map(|arg| arg.to_string()));
                self.0.borrow_mut().push(argv);
                Ok(crate::command::CommandOutput {
                    status: 0,
                    stdout: b" M src/main.rs\0".to_vec(),
                    stderr: Vec::new(),
                })
            }
        }
        let runner = Recording(std::cell::RefCell::new(Vec::new()));
        assert_eq!(
            changed_in(&runner, Path::new("/w")),
            Ok(vec![" M src/main.rs".to_string()])
        );
        assert_eq!(
            runner.0.into_inner(),
            [[
                "git",
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--untracked-files=all",
                "-z",
                "--"
            ]]
        );
    }

    /// The claim the whole design rests on: while nothing moves, a tick asks
    /// git and sykli nothing.
    #[test]
    fn nothing_is_asked_again_until_a_repositorys_files_move() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".toimija")).unwrap();
        std::fs::write(root.join(workspace::WORKSPACE_PATH), "").unwrap();
        for name in ["one", "two"] {
            std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
            std::fs::write(root.join(name).join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        let runner = crate::command::ProcessCommandRunner;
        let mut asked: Vec<Vec<String>> = Vec::new();
        let mut memory = Memory::default();
        let start = Instant::now();
        let look = |memory: &mut Memory, asked: &mut Vec<Vec<String>>, at: Instant| {
            memory
                .view(&runner, &root, None, at, &mut |names| {
                    asked.push(names.to_vec());
                    names
                        .iter()
                        .map(|name| (name.clone(), Asked::default()))
                        .collect()
                })
                .unwrap()
        };

        look(&mut memory, &mut asked, start);
        assert_eq!(asked, [["one", "two"]]);

        // The same files a tick later: nothing moved, and nothing is asked.
        assert!(!memory.moved(&root));
        look(&mut memory, &mut asked, start + TICK);
        assert_eq!(asked.len(), 1);

        // One repository's index moves: that is seen, and only it is asked.
        std::fs::write(root.join("two/.git/index"), "x").unwrap();
        assert!(memory.moved(&root));
        look(&mut memory, &mut asked, start + TICK * 2);
        assert_eq!(asked.last().unwrap(), &["two"]);

        // A handover left on a work, kept in the clone's common git dir, and
        // a session opened in another worktree of the clone are both seen.
        crate::work::write_handover(
            &root.join("one/.git"),
            &crate::work::Handover {
                written_at: 1,
                session: None,
                branch: Some("main".to_string()),
                head: None,
                unfinished: None,
                next: Some("seen".to_string()),
                surprised: None,
            },
        )
        .unwrap();
        assert!(memory.moved(&root));
        look(&mut memory, &mut asked, start + TICK * 2);
        assert!(!memory.moved(&root));
        let linked = root.join("one-linked");
        std::fs::create_dir_all(root.join("one/.git/worktrees/linked")).unwrap();
        std::fs::write(
            root.join("one/.git/worktrees/linked/gitdir"),
            format!("{}\n", linked.join(".git").display()),
        )
        .unwrap();
        std::fs::create_dir_all(linked.join(".toimija")).unwrap();
        look(&mut memory, &mut asked, start + TICK * 2);
        assert!(!memory.moved(&root));
        std::fs::create_dir_all(linked.join(".toimija/sessions/1-1")).unwrap();
        assert!(memory.moved(&root));
        look(&mut memory, &mut asked, start + TICK * 2);

        // Uncommitted edits touch no file git keeps, so a quiet repository
        // is still asked again after the slow timer.
        look(&mut memory, &mut asked, start + QUIET_RECHECK + TICK * 3);
        assert_eq!(asked.last().unwrap(), &["one", "two"]);

        // And `r` forgets everything.
        memory.clear();
        look(&mut memory, &mut asked, start + QUIET_RECHECK + TICK * 4);
        assert_eq!(asked.last().unwrap(), &["one", "two"]);
    }

    #[cfg(unix)]
    #[test]
    fn keys_pick_a_repository_open_its_graph_and_come_back() {
        use screen::Key;
        let mut pane = Pane {
            showing: Showing::Projects,
            only: None,
            projects: vec!["Tools".to_string()],
            follows: false,
            repositories: vec!["one".to_string(), "two".to_string()],
            picked: 0,
            scroll: Default::default(),
        };
        assert_eq!(pane.press(Key::Down), Asks::Draw);
        assert_eq!(pane.press(Key::Char(b'j')), Asks::Draw);
        assert_eq!(pane.picked(), Some("two"), "it stops at the last one");
        assert_eq!(pane.press(Key::Char(b'g')), Asks::Draw);
        assert_eq!(pane.showing, Showing::Graph("two".to_string()));
        // In a graph the picking keys do nothing, and back returns.
        assert_eq!(pane.press(Key::Down), Asks::Nothing);
        assert_eq!(pane.press(Key::Back), Asks::Draw);
        assert_eq!(pane.showing, Showing::Projects);
        assert_eq!(pane.press(Key::Up), Asks::Draw);
        assert_eq!(pane.picked(), Some("one"));
        // `p` moves to the next project and starts at its first repository.
        pane.picked = 1;
        assert_eq!(pane.press(Key::Char(b'p')), Asks::Draw);
        assert_eq!((pane.only.as_deref(), pane.picked), (Some("Tools"), 0));
        assert_eq!(pane.press(Key::Char(b'q')), Asks::Quit);
        assert_eq!(pane.press(Key::Char(b'r')), Asks::Again);
    }

    #[test]
    fn p_steps_through_every_project_and_back_to_all() {
        let names = vec!["Platform".to_string(), "Tools".to_string()];
        assert_eq!(next_project(&names, None).as_deref(), Some("Platform"));
        assert_eq!(
            next_project(&names, Some("platform")).as_deref(),
            Some("Tools")
        );
        assert_eq!(next_project(&names, Some("Tools")), None);
        assert_eq!(next_project(&[], None), None);
    }

    #[test]
    fn the_pane_is_told_which_shell_to_follow_and_a_person_is_not() {
        let tmux = |name: &str| (name == "TMUX").then(|| "/tmp/tmux-1/default,1,0".to_string());
        let (_, args) = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            Some("One"),
            &tmux,
            None,
            Some(4242),
        )
        .unwrap();
        assert!(
            args[1].contains("'/bin/toimija side --project One --follow 4242'"),
            "{}",
            args[1]
        );
        // The command a person is told to type names no process.
        let said = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &|_| None,
            None,
            Some(4242),
        )
        .unwrap_err();
        assert!(said.contains("/bin/toimija side\n"), "{said}");
        assert!(!said.contains("4242"), "{said}");
    }

    /// A project a session implied is told to the pane as inferred, so the
    /// pane keeps following a shell; a project a person named is not.
    /// A following pane takes the project of the repository the shell is in,
    /// all of them when that is in no project, and the inferred one only
    /// where the shell is in no repository at all.
    #[test]
    fn a_following_pane_takes_the_project_of_where_the_shell_is() {
        let members = vec![
            ("Tools".to_string(), vec!["a".to_string(), "b".to_string()]),
            ("Solo".to_string(), vec!["b".to_string()]),
        ];
        assert_eq!(
            followed_project(Some("b"), &members, Some("Tools")).as_deref(),
            Some("Solo")
        );
        assert_eq!(followed_project(Some("z"), &members, Some("Tools")), None);
        assert_eq!(
            followed_project(None, &members, Some("Tools")).as_deref(),
            Some("Tools")
        );
        assert_eq!(followed_project(None, &members, None), None);
    }

    #[test]
    fn a_pane_is_told_when_its_project_was_inferred() {
        let env = |name: &str| (name == "TMUX").then(|| "/tmp/tmux-1/default,1,0".to_string());
        let said = |inferred| {
            opener_with(
                Path::new("/bin/toimija"),
                Path::new("/work"),
                Some("One"),
                inferred,
                &env,
                None,
                Some(4242),
            )
            .unwrap()
            .1
        };
        assert!(
            said(true)[1].contains("--project One --inferred-project --follow 4242"),
            "{}",
            said(true)[1]
        );
        assert!(
            !said(false)[1].contains("--inferred-project"),
            "{}",
            said(false)[1]
        );
    }

    #[test]
    fn inside_tmux_open_is_a_toggle_that_keeps_focus() {
        let env = |name: &str| (name == "TMUX").then(|| "/tmp/tmux-1/default,1,0".to_string());
        let (program, args) = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &env,
            None,
            None,
        )
        .unwrap();
        assert_eq!(program, "sh");
        // A pane titled as the view is closed; otherwise one is opened.
        assert!(args[1].contains("s/ toimija side$//p"), "{}", args[1]);
        assert!(
            args[1].contains("tmux kill-pane -t \"$pane\""),
            "{}",
            args[1]
        );
        assert!(
            args[1].contains("else tmux split-window -h -d -l 38 -c /work '/bin/toimija side'"),
            "{}",
            args[1]
        );
    }

    #[test]
    fn a_project_name_cannot_become_shell_or_applescript() {
        // One word for the shell, however it is written.
        assert_eq!(shell_quote("a'; rm -rf ~; \""), "'a'\\''; rm -rf ~; \"'");
        assert_eq!(shell_quote("SDLC"), "SDLC");
        assert_eq!(shell_quote(""), "''");
        // And one string for AppleScript.
        assert_eq!(applescript_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_that_went_away_is_known_and_a_quiet_one_is_not() {
        use screen::Read;
        let mut ends = [0 as libc::c_int; 2];
        // SAFETY: a two-element array for the two ends of a pipe.
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let (reading, writing) = (ends[0], ends[1]);
        // Other tests start programs meanwhile; one that inherited the
        // writing end would keep the pipe open after this test closed it.
        for end in ends {
            // SAFETY: setting a flag on a descriptor this test opened.
            unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let soon = Duration::from_millis(10);
        assert_eq!(screen::read_from(reading, soon), Read::Nothing);
        // SAFETY: one byte from a live buffer into an open descriptor.
        assert_eq!(unsafe { libc::write(writing, b"q".as_ptr().cast(), 1) }, 1);
        assert_eq!(screen::read_from(reading, soon), Read::Byte(b'q'));
        // SAFETY: closing a descriptor this test opened.
        unsafe { libc::close(writing) };
        assert_eq!(screen::read_from(reading, soon), Read::Gone);
        // SAFETY: as above.
        unsafe { libc::close(reading) };
    }

    #[test]
    fn a_repository_is_shown_under_the_smallest_project_that_declares_it() {
        let members = vec![
            (
                "Platform".to_string(),
                vec!["one".to_string(), "two".to_string(), "three".to_string()],
            ),
            ("Two".to_string(), vec!["two".to_string()]),
        ];
        assert_eq!(project_of(&members, "two").as_deref(), Some("Two"));
        assert_eq!(project_of(&members, "one").as_deref(), Some("Platform"));
        assert_eq!(project_of(&members, "elsewhere"), None);
        let committed = committed_from(
            b"1700000000 feat/one\n1700000500 origin/main\nodd line\n",
            &mut Vec::new(),
        );
        assert_eq!(committed.get("feat/one"), Some(&1_700_000_000));
        assert_eq!(committed.get("origin/main"), Some(&1_700_000_500));
        assert_eq!(committed.len(), 2);
    }

    /// WP-08B TOI-004: a git that does not start or does not succeed is a
    /// said gap, not an empty map of commit times.
    #[test]
    fn a_git_that_does_not_answer_is_said_not_an_empty_map() {
        enum Answer {
            SpawnFails,
            Exit(i32),
            Output(&'static str),
        }
        struct Stub(Answer);
        impl CommandRunner for Stub {
            fn run(
                &self,
                _cwd: &Path,
                _program: &str,
                _args: &[&str],
            ) -> std::io::Result<crate::command::CommandOutput> {
                match &self.0 {
                    Answer::SpawnFails => Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "no git here",
                    )),
                    Answer::Exit(status) => Ok(crate::command::CommandOutput {
                        status: *status,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    }),
                    Answer::Output(stdout) => Ok(crate::command::CommandOutput {
                        status: 0,
                        stdout: stdout.as_bytes().to_vec(),
                        stderr: Vec::new(),
                    }),
                }
            }
        }
        assert_eq!(
            committed_by_branch(&Stub(Answer::SpawnFails), Path::new("/w"), &mut Vec::new())
                .unwrap_err(),
            "git could not be run: no git here"
        );
        assert_eq!(
            committed_by_branch(&Stub(Answer::Exit(128)), Path::new("/w"), &mut Vec::new())
                .unwrap_err(),
            "git for-each-ref failed (exit 128)"
        );
        // The success path is unchanged: the same map as before.
        let committed = committed_by_branch(
            &Stub(Answer::Output("1700000000 feat/one\n")),
            Path::new("/w"),
            &mut Vec::new(),
        )
        .expect("read");
        assert_eq!(committed.get("feat/one"), Some(&1_700_000_000));
        assert_eq!(committed.len(), 1);
    }

    /// WP-08B FS-005 / WI-6b (#324): a ref name is an identity — matched
    /// against the graph's branch names — so it decodes strictly. A name that
    /// is not UTF-8 is a said gap, excluded from the map, never a lossy U+FFFD
    /// key that could alias another branch's commit time onto it. The
    /// strictness removed, the lossy key enters the map and this test goes red.
    #[test]
    fn an_unrepresentable_ref_name_is_a_said_gap_not_a_lossy_key() {
        let mut gaps = Vec::new();
        let committed = committed_from(
            b"1700000000 feat/one\n1700000500 bad\xffname\n1700000600 origin/main\n",
            &mut gaps,
        );
        // The representable branches keep their commit times.
        assert_eq!(committed.get("feat/one"), Some(&1_700_000_000));
        assert_eq!(committed.get("origin/main"), Some(&1_700_000_600));
        // The unrepresentable name is excluded from the map and said as a
        // gap, never entered as a lossy U+FFFD key.
        assert_eq!(committed.len(), 2, "{committed:?}");
        assert!(
            !committed.keys().any(|key| key.contains('\u{FFFD}')),
            "no lossy U+FFFD key may enter the map: {committed:?}"
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("not UTF-8"), "{:?}", gaps[0]);

        // Two distinct non-UTF-8 names must not alias to one key: both are
        // refused and said, so neither can collide with the other.
        let mut gaps2 = Vec::new();
        let committed2 = committed_from(b"1 bad\xffname\n2 bad\xfename\n", &mut gaps2);
        assert!(committed2.is_empty(), "{committed2:?}");
        assert_eq!(gaps2.len(), 2, "{gaps2:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_click_and_a_turn_of_the_wheel_are_read_and_the_rest_is_not() {
        use screen::Key;
        assert_eq!(
            screen::mouse("0;12;7M"),
            Some(Key::Click { column: 12, row: 7 })
        );
        assert_eq!(screen::mouse("64;3;3M"), Some(Key::Wheel(-1)));
        assert_eq!(screen::mouse("65;3;3M"), Some(Key::Wheel(1)));
        assert_eq!(screen::mouse("0;12;7m"), None, "a release");
        assert_eq!(screen::mouse("2;12;7M"), None, "another button");
        assert_eq!(screen::mouse("0;12M"), None);
        assert_eq!(screen::mouse(""), None);
        // The wheel scrolls the graph by three rows and stops at its top.
        let mut pane = Pane {
            showing: Showing::Projects,
            only: None,
            projects: Vec::new(),
            follows: false,
            repositories: vec!["one".to_string(), "two".to_string()],
            picked: 0,
            scroll: Default::default(),
        };
        assert_eq!(pane.press(Key::Wheel(1)), Asks::Draw);
        assert_eq!(pane.scroll.get(), 3);
        pane.press(Key::Wheel(-1));
        pane.press(Key::Wheel(-1));
        assert_eq!(pane.scroll.get(), 0);
        // Picking another repository starts its graph from the top.
        pane.press(Key::Wheel(1));
        pane.press(Key::Down);
        assert_eq!(pane.scroll.get(), 0);
    }

    #[test]
    fn a_jump_types_cd_only_where_it_can_and_says_what_it_did() {
        let copies = [follow::WorkingCopy {
            dir: "/work/_worktrees/it's here".into(),
            branch: Some("feat/one".to_string()),
            handover: None,
        }];
        assert_eq!(
            jump(&copies, "feat/none", Some(1), Some("tmux:%1")),
            "no working copy has feat/none"
        );
        // A pane opened by hand does not know which shell to type into.
        assert_eq!(
            jump(&copies, "feat/one", None, None),
            "not opened by --open: cd '/work/_worktrees/it'\\''s here'"
        );
        // A shell that is not there is not known to be free: nothing is typed.
        assert_eq!(
            jump(&copies, "feat/one", Some(u32::MAX - 7), Some("tmux:%1")),
            "cannot tell if your shell is free"
        );
        let tmux = typing("tmux:%3", "cd '/a b'").unwrap();
        assert_eq!(tmux[0].1, ["send-keys", "-t", "%3", "-l", "cd '/a b'"]);
        assert_eq!(tmux[1].1, ["send-keys", "-t", "%3", "Enter"]);
        let ghostty = typing("ghostty:/dev/ttys004", "cd '/a \"b\"'").unwrap();
        assert_eq!(ghostty[0].0, "osascript");
        assert!(ghostty[0].1[1].contains("first terminal whose tty is \"/dev/ttys004\""));
        assert!(ghostty[0].1[1].contains("input text \"cd '/a \\\"b\\\"'\" to shell"));
        assert!(ghostty[0].1[1].contains("send key \"enter\" to shell"));
        assert_eq!(typing("elsewhere", "cd /"), None);
    }

    #[test]
    fn sykli_says_how_far_ahead_each_branch_is_and_silence_is_not_nought() {
        let status = r#"{"schema":"sykli-branch-status.v1","branches":[
            {"branch":"feat/one","ahead":3,"behind":0},
            {"branch":"main","ahead":0,"behind":2},
            {"branch":"odd"}]}"#;
        let ahead = ahead_from(&serde_json::from_str(status).unwrap());
        assert_eq!(ahead.get("feat/one"), Some(&3));
        assert_eq!(ahead.get("main"), Some(&0));
        assert_eq!(ahead.get("odd"), None, "no count given is no count");
        assert!(ahead_from(&serde_json::json!({})).is_empty());
        assert!(ahead_from(&serde_json::json!({"branches": "odd"})).is_empty());
    }

    #[test]
    fn a_row_is_cleared_before_it_is_written_and_never_after() {
        let body = vec![look::Text::of(look::Tone::Plain, "x".repeat(38))];
        let frame = frame_of(
            "SDLC",
            "12:00 UTC",
            0,
            &body,
            &look::keys(&[("q", "quit")]),
            None,
            None,
            None,
            None,
            38,
            12,
            look::Palette::Basic,
        );
        assert!(frame.contains(&"x".repeat(38)));
        // Erasing after a full row would take its last column with it.
        let mut erased = 0;
        for (at, _) in frame.match_indices("\x1b[K") {
            erased += 1;
            let before = &frame[..at];
            assert!(
                before.ends_with("\r\n") || before.ends_with('H'),
                "erased after {:?}",
                &before[before.len().saturating_sub(12)..]
            );
        }
        assert_eq!(erased, 6, "four rows from the top and the two at the foot");
    }

    /// Each key a view names in its last row does there what the row says.
    #[test]
    fn every_key_a_view_names_does_what_it_says_there() {
        use screen::Key;
        for showing in [
            Showing::Projects,
            Showing::Graph("one".to_string()),
            Showing::Relations,
            Showing::Agents,
        ] {
            for (key, what) in key_row(&showing) {
                let mut pane = Pane {
                    showing: showing.clone(),
                    only: None,
                    projects: vec!["a".to_string(), "b".to_string()],
                    follows: true,
                    repositories: vec!["one".to_string()],
                    picked: 0,
                    scroll: Default::default(),
                };
                let byte = key.as_bytes()[0];
                match *what {
                    // A click is placed by what was drawn.
                    "pick" => continue,
                    "back" => {
                        assert_eq!(pane.press(Key::Char(byte)), Asks::Draw);
                        assert_eq!(pane.showing, Showing::Projects, "{showing:?}");
                    }
                    "project" => {
                        assert_eq!(pane.press(Key::Char(byte)), Asks::Draw);
                        assert_eq!(pane.showing, showing, "{key} in {showing:?}");
                        assert_eq!(pane.only.as_deref(), Some("a"), "{key} in {showing:?}");
                    }
                    "read" => assert_eq!(pane.press(Key::Char(byte)), Asks::Again),
                    "quit" => assert_eq!(pane.press(Key::Char(byte)), Asks::Quit),
                    other => panic!("{other} is not a known key's meaning"),
                }
            }
        }
    }

    /// View 4 says what needs you in full, and the reviews and gates of the
    /// picked repository's branches are part of it: it reads them, though
    /// it does not draw them.
    #[test]
    fn the_view_of_what_needs_you_reads_the_picked_repository_s_branches() {
        let pane = |showing: Showing| Pane {
            showing,
            only: None,
            projects: Vec::new(),
            follows: false,
            repositories: vec!["one".to_string(), "two".to_string()],
            picked: 1,
            scroll: Default::default(),
        };
        assert_eq!(
            pane(Showing::Projects).graph_wanted().as_deref(),
            Some("two")
        );
        assert_eq!(pane(Showing::Agents).graph_wanted().as_deref(), Some("two"));
        assert_eq!(
            pane(Showing::Graph("one".to_string()))
                .graph_wanted()
                .as_deref(),
            Some("one")
        );
        assert_eq!(pane(Showing::Relations).graph_wanted(), None);
    }

    #[test]
    fn a_number_goes_straight_to_its_view() {
        use screen::Key;
        let mut pane = Pane {
            showing: Showing::Projects,
            only: None,
            projects: Vec::new(),
            follows: false,
            repositories: vec!["one".to_string()],
            picked: 0,
            scroll: Default::default(),
        };
        assert_eq!(pane.press(Key::Char(b'3')), Asks::Draw);
        assert_eq!(pane.showing, Showing::Relations);
        assert_eq!(pane.press(Key::Char(b'4')), Asks::Draw);
        assert_eq!(pane.showing, Showing::Agents);
        assert_eq!(pane.press(Key::Char(b'2')), Asks::Draw);
        assert_eq!(pane.showing, Showing::Graph("one".to_string()));
        assert_eq!(pane.press(Key::Char(b'1')), Asks::Draw);
        assert_eq!(pane.showing, Showing::Projects);
        // With no repository to pick there is no graph to go to.
        pane.repositories.clear();
        assert_eq!(pane.press(Key::Char(b'2')), Asks::Nothing);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn in_ghostty_the_pane_goes_beside_the_terminal_it_was_typed_in() {
        let env = |name: &str| (name == "TERM_PROGRAM").then(|| "ghostty".to_string());
        let (program, args) = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &env,
            Some("/dev/ttys004"),
            None,
        )
        .unwrap();
        assert_eq!(program, "osascript");
        assert!(
            args[1].contains("set here to first terminal whose tty is \"/dev/ttys004\""),
            "{}",
            args[1]
        );
        // Never the front window: with several open it may be another one.
        assert!(!args[1].contains("front window"), "{}", args[1]);
        // With no PATH to hand on, the command is the bare one.
        assert!(!args[1].contains("/usr/bin/env PATH="), "{}", args[1]);
        // Closing asks the view to quit before the pane is taken away.
        let quit = args[1]
            .find("input text \"q\" to pane")
            .expect("the view is asked to quit");
        let close = args[1].find("close pane").expect("the pane is closed");
        assert!(quit < close, "{}", args[1]);

        // With no terminal of its own it refuses rather than guess a window.
        let refused = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &env,
            None,
            None,
        )
        .unwrap_err();
        assert!(
            refused.contains("no telling which Ghostty window"),
            "{refused}"
        );
    }

    #[test]
    fn the_ghostty_pane_is_given_the_path_that_finds_the_other_tools() {
        let env = |name: &str| match name {
            "TERM_PROGRAM" => Some("ghostty".to_string()),
            "PATH" => Some("/home/me/.cargo/bin:/usr/bin:/a b".to_string()),
            _ => None,
        };
        let opened = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &env,
            Some("/dev/ttys004"),
            None,
        );
        if cfg!(target_os = "macos") {
            let (_, args) = opened.unwrap();
            assert!(
                args[1].contains(
                    "/usr/bin/env PATH='/home/me/.cargo/bin:/usr/bin:/a b' /bin/toimija side"
                ),
                "{}",
                args[1]
            );
        }
    }

    #[test]
    fn a_terminal_that_cannot_be_asked_says_what_to_run() {
        let said = opener(
            Path::new("/bin/toimija"),
            Path::new("/work"),
            None,
            &|_| None,
            None,
            None,
        )
        .unwrap_err();
        assert!(said.contains("/bin/toimija side"), "{said}");
    }
}
