//! `toimija sessions` — read-only awareness of the sessions working on this
//! repository, by work.
//!
//! Presence answers: who is here?  Intent answers: why are they here?
//! Scope answers: what might they touch?  Overlap answers: should another agent
//! be careful?
//!
//! A work is its branch ([`crate::work`]). Listing only *reads* the
//! `.toimija/sessions/*/session.json` of every worktree of the clone (the
//! clone's common git dir names them), and the sessions `run` opened outside
//! any repository whose declared scope names one of those worktrees; it checks
//! best-effort process liveness and renders. It assigns nothing, signals
//! nothing, kills nothing, starts no git process and touches no network.
//! Toimija coordinates visibility, not decisions; the human remains the
//! orchestrator.
//!
//! A marker lives as long as its `run`, which removes it when its agent
//! exits. A `run` killed before it could do so leaves a marker whose process
//! is provably gone: that session is over, so it is not listed, and the next
//! `run` beside it removes it ([`prune_ended`]).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Serialize;
use tracing::{debug, info, warn};

use crate::command::{CommandOutput, CommandRunner};
use crate::coverage::Coverage;
use crate::session::{SESSIONS_SUBDIR, SessionMarker};

/// A session whose `run` has not stamped its marker for this long is stale:
/// its process is not provably gone, but it has not been seen. `run` stamps
/// once a minute while its agent runs, so a stale session's `run` is stopped,
/// or runs where this machine cannot see it.
pub const STALE_AFTER_SECS: u64 = 90 * 60;

/// What a `kill -0` probe actually proved. Three-valued because a
/// nonzero exit alone proves nothing: `kill -0` fails with EPERM when the
/// process *exists* under another user, and the probe itself can fail to
/// spawn. Only ESRCH ("no such process") proves death.
///
/// The asymmetry is deliberate and one-directional: a session is left out of
/// the listing, and its marker removed, only on `Dead` — "not provably
/// alive" is never "provably dead".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PidCheck {
    /// The process exists: `kill -0` succeeded, or failed with EPERM
    /// (it is alive under another user, just not signalable by us).
    Alive,
    /// The process is provably gone: the probe reported ESRCH, or the pid is
    /// held by a process that started at another time than the one the
    /// marker recorded (a reused pid).
    Dead,
    /// The probe gave no certain answer: it failed to spawn, or failed
    /// with unrecognized diagnostics. Never treated as dead.
    Unknown,
}

/// Resolved liveness of a listed session, derived from its marker — never
/// stored, always recomputed when listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Liveness {
    /// Its `run` stamped the marker within [`STALE_AFTER_SECS`].
    Active,
    /// Its process is not provably gone, but its `run` has not stamped the
    /// marker for [`STALE_AFTER_SECS`].
    Stale,
}

/// Severity of an overlap warning. Deliberately only two levels, and both are
/// *descriptive*: they report a situation, they never prescribe an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
}

/// One advisory observation about the live session set. Never an instruction —
/// "two live sessions on the same branch", not "codex should stop".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    pub severity: Severity,
    pub message: String,
}

/// A session as presented by `toimija sessions`: its marker and resolved
/// liveness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionView {
    #[serde(flatten)]
    pub marker: SessionMarker,
    pub liveness: Liveness,
    /// The process probe, distinct from heartbeat age. Never persisted in the
    /// marker. A listed session is never `dead`.
    pub pid_check: PidCheck,
    /// The work: the branch its worktree has checked out now, as that
    /// worktree's `HEAD` file names it. Absent for a detached HEAD, outside
    /// any repository, and where no clone was read. The marker's `branch` is
    /// the one it started on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
    /// The working copy its marker was found in: where `run` opened it,
    /// whatever the marker's own `worktree` field says. `None` outside any
    /// repository, and where no clone was read.
    #[serde(skip)]
    pub folder: Option<PathBuf>,
}

/// How a session beside this worktree's own was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    /// Its marker is in another worktree of the clone.
    Worktree,
    /// `run` opened it outside any repository, and its declared scope names
    /// this repository or one of its worktrees.
    Scope,
}

/// A session of the clone that is not in the worktree the command runs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Elsewhere {
    #[serde(flatten)]
    pub view: SessionView,
    pub found: Found,
}

/// The sessions `run` opened outside any repository, read once and handed to
/// every clone that asks which of them name it.
pub enum Outside {
    /// Not asked: what needs only the clone's own worktrees.
    Skipped,
    Read(Box<SessionsReport>),
    /// They could not be read, and why.
    NotRead(String),
}

/// Read the sessions `run` opened outside any repository. Reading them never
/// creates the state directory; an absent one holds none.
pub fn outside(runner: &dyn CommandRunner) -> Outside {
    let Some(root) = crate::session::outside_root() else {
        return Outside::NotRead(format!(
            "no state directory for sessions outside repositories: set {} or HOME to an \
             absolute path",
            crate::session::STATE_DIR_ENV
        ));
    };
    match report(runner, &root) {
        Ok(report) => Outside::Read(Box::new(report)),
        Err(error) => Outside::NotRead(format!("{error:#}")),
    }
}

impl SessionView {
    /// Short label for messages: the first argv element (the agent program).
    pub fn agent_label(&self) -> &str {
        self.marker
            .agent
            .first()
            .map(String::as_str)
            .unwrap_or("unknown")
    }
}

/// The full, renderable result of a `sessions` listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionsReport {
    pub sessions: Vec<SessionView>,
    pub warnings: Vec<Warning>,
    /// Coverage of the marker scan itself: `available` means
    /// every sibling marker was read; `degraded` means at least one marker is
    /// unreadable or malformed, so the listing may be missing a live sibling.
    pub coverage: Coverage,
    /// The repository's other worktrees whose work is done here
    /// ([`crate::worktrees`]). Absent outside a repository and when there
    /// are none; a listing that could not be worked out whole adds a warning.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub finished_worktrees: Vec<crate::worktrees::FinishedWorktree>,
    /// In a repository: the sessions of the clone's other worktrees, and the
    /// sessions `run` opened outside any repository whose declared scope
    /// names this repository or one of its worktrees. `sessions` stays the
    /// worktree the command runs in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<Elsewhere>,
    /// Whether this lists a clone by work, rather than one folder.
    #[serde(skip)]
    pub by_work: bool,
    /// The folders the listed sessions use or name in scope, and why that
    /// cannot be known whole when it cannot ([`Held`]).
    #[serde(skip)]
    pub held: Held,
    /// The finished worktrees could not all be worked out; a warning says
    /// why.
    #[serde(skip)]
    pub finished_partial: bool,
}

/// The folders sessions use or name in their declared scope: a worktree
/// that holds one, or lies above one, is in use, and so is every worktree
/// inside a folder a declared scope names. `unknown` says why some cannot
/// be known: a marker that cannot be read, in any worktree or outside any
/// repository, could name any of them. A catch-all scope entry that the W-8
/// bound refuses ([`catch_all_rejection`]) names nothing: a session scoped
/// to a folder that directly holds sibling repositories holds none of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// The folders sessions work in and the paths their scopes name: each
    /// holds the folder it is in, and every folder above it.
    pub paths: Vec<PathBuf>,
    /// The paths declared scopes name: each also holds every folder inside
    /// it. A session scoped to a parent folder holds every worktree under
    /// it, as ohjaa counts a scope — unless the W-8 bound refuses the entry.
    pub scopes: Vec<PathBuf>,
    pub unknown: Option<String>,
}

impl Held {
    /// Whether a session uses or names the folder `dir`, something inside
    /// it, or, by a declared scope, a folder around it. Whole path parts:
    /// `/a/b` does not hold `/a/bc`.
    pub fn holds(&self, dir: &Path) -> bool {
        let dir = canonical(dir);
        self.paths.iter().any(|path| path.starts_with(&dir))
            || self.scopes.iter().any(|scope| dir.starts_with(scope))
    }

    /// Add what `view` uses and names.
    pub fn note(&mut self, view: &SessionView) {
        self.paths.extend(used_by(view));
        self.scopes.extend(scoped(view));
    }
}

impl SessionsReport {
    /// Add the finished worktrees, and a warning when they were not all
    /// worked out.
    pub fn with_finished(mut self, finished: crate::worktrees::Finished) -> Self {
        if let Some(message) = finished.warning() {
            self.warnings.push(Warning {
                severity: Severity::Warning,
                message,
            });
            self.finished_partial = true;
        }
        self.finished_worktrees = finished.worktrees;
        self
    }

    /// Whether every part of the listing was read: every session marker and
    /// worktree (`coverage`), and the finished worktrees. A listing that is
    /// not whole is still printed, and `sessions` exits 4.
    pub fn whole(&self) -> bool {
        self.coverage.status == crate::coverage::CoverageStatus::Available && !self.finished_partial
    }
}

/// Read every session marker under `<root>/.toimija/sessions/`, leave out
/// those whose process is provably gone, resolve liveness, and compute
/// overlap warnings: one folder's sessions. Read-only; a single malformed
/// marker is reported, not fatal — one bad file must not blind an agent to
/// its siblings.
pub fn report(runner: &dyn CommandRunner, root: &Path) -> Result<SessionsReport> {
    let scan = read_views(runner, root)?;
    let mut warnings = overlap_warnings(&scan.views);
    warnings.extend(unreadable_warnings(&scan.unreadable));
    let coverage = scan_coverage(scan.unreadable.len());
    info!(
        event = "toimija.sessions.listed",
        total = scan.views.len(),
        warnings = warnings.len(),
        unreadable = scan.unreadable.len()
    );
    // An unreadable marker may be a session in this folder, whose scope may
    // name any other.
    let mut held = Held::default();
    if !scan.unreadable.is_empty() {
        held.paths.push(canonical(root));
        held.unknown = Some(unreadable_reason(scan.unreadable.len()));
    }
    for view in &scan.views {
        held.note(view);
    }
    Ok(SessionsReport {
        sessions: scan.views,
        warnings,
        coverage,
        finished_worktrees: Vec::new(),
        elsewhere: Vec::new(),
        by_work: false,
        held,
        finished_partial: false,
    })
}

/// The sessions of the clone the worktree at `here` belongs to: its own
/// (`sessions`); those in the clone's other worktrees, which `common`, its
/// common git dir, names; and those of `outside` whose declared scope names
/// one of the clone's worktrees (`elsewhere`). Overlap warnings and coverage
/// span them all. Read from files, with one `kill -0` per marker; no git
/// process.
pub fn clone_report(
    runner: &dyn CommandRunner,
    here: &Path,
    common: Option<&Path>,
    outside: &Outside,
) -> Result<SessionsReport> {
    let (checkouts, gaps_in_layout) = common.map(crate::work::checkouts).unwrap_or_default();
    let own = canonical(here);

    // Sessions that cannot be read are a gap in the listing, here as in
    // every other worktree, never a failure of the command.
    let scan = views_or_gap(runner, here);
    let mut unreadable = scan.unreadable;
    let mut held = Held::default();
    if !unreadable.is_empty() {
        held.paths.push(own.clone());
    }
    let mut sessions = scan.views;
    // The work checked out here, from this worktree's own HEAD file.
    let here_work =
        crate::work::git_dir_of(here).and_then(|git_dir| crate::work::branch_at(&git_dir));
    for view in &mut sessions {
        view.work = here_work.clone();
        view.folder = Some(own.clone());
    }

    let mut elsewhere = Vec::new();
    for copy in checkouts.iter().filter(|copy| canonical(&copy.dir) != own) {
        let scan = views_or_gap(runner, &copy.dir);
        if !scan.unreadable.is_empty() {
            held.paths.push(canonical(&copy.dir));
        }
        unreadable.extend(scan.unreadable);
        for mut view in scan.views {
            view.work = copy.branch.clone();
            view.folder = Some(canonical(&copy.dir));
            elsewhere.push(Elsewhere {
                view,
                found: Found::Worktree,
            });
        }
    }

    let dirs: Vec<PathBuf> = std::iter::once(own.clone())
        .chain(checkouts.iter().map(|copy| canonical(&copy.dir)))
        .collect();
    // A worktree the common git dir names but that cannot be read: its
    // sessions were never scanned, and any of them may name another.
    let mut gaps: Vec<String> = gaps_in_layout
        .into_iter()
        .map(|gap| format!("worktree not read: {gap}"))
        .collect();
    // A git dir kept apart under another name does not say where its main
    // working copy is; from anywhere but that copy, its sessions are unread.
    if let Some(common) = common
        && crate::work::main_copy_unnamed(common)
        && crate::work::git_dir_of(here).map(|git_dir| canonical(&git_dir))
            != Some(canonical(common))
    {
        gaps.push(format!(
            "worktree not read: the main working copy of {} (a git dir not named .git does not \
             say where it is)",
            common.display()
        ));
    }
    if let Some(gap) = gaps.first() {
        held.unknown = Some(gap.clone());
    }
    match outside {
        Outside::Skipped => {}
        Outside::NotRead(reason) => {
            gaps.push(format!("sessions outside any repository: {reason}"));
            held.unknown = Some(reason.clone());
        }
        Outside::Read(report) => {
            for unreadable in report
                .warnings
                .iter()
                .filter(|warning| warning.message.starts_with(UNREADABLE))
            {
                gaps.push(format!("outside any repository, {}", unreadable.message));
            }
            if report.coverage.status != crate::coverage::CoverageStatus::Available {
                held.unknown = Some(
                    report
                        .coverage
                        .reason
                        .clone()
                        .unwrap_or_else(|| "a session marker outside any repository".into()),
                );
            }
            for view in &report.sessions {
                // At or inside a worktree, or a scope around one.
                let named = used_by(view).any(|path| dirs.iter().any(|dir| path.starts_with(dir)))
                    || scoped(view).any(|scope| dirs.iter().any(|dir| dir.starts_with(&scope)));
                if named {
                    elsewhere.push(Elsewhere {
                        view: view.clone(),
                        found: Found::Scope,
                    });
                }
            }
        }
    }
    elsewhere.sort_by(|a, b| {
        (a.found == Found::Scope, &a.view.work)
            .cmp(&(b.found == Found::Scope, &b.view.work))
            .then_with(|| b.view.marker.started_at.cmp(&a.view.marker.started_at))
            .then_with(|| a.view.marker.id.cmp(&b.view.marker.id))
    });
    unreadable.sort();
    // An unreadable marker, in any worktree, may be a session whose scope
    // names any of them.
    if !unreadable.is_empty() && held.unknown.is_none() {
        held.unknown = Some(unreadable_reason(unreadable.len()));
    }

    let all: Vec<SessionView> = sessions
        .iter()
        .cloned()
        .chain(elsewhere.iter().map(|other| other.view.clone()))
        .collect();
    for view in &all {
        held.note(view);
    }
    let mut warnings = overlap_warnings(&all);
    warnings.extend(unreadable_warnings(&unreadable));
    for gap in &gaps {
        warnings.push(Warning {
            severity: Severity::Warning,
            message: gap.clone(),
        });
    }
    let coverage = match (unreadable.len(), gaps.is_empty()) {
        (0, true) => Coverage::available(MARKER_SCAN_SOURCE),
        (count, _) => Coverage::degraded(
            MARKER_SCAN_SOURCE,
            [
                (count > 0).then(|| {
                    format!(
                        "{count} session marker(s) unreadable; the listing may be missing a \
                         live sibling"
                    )
                }),
                (!gaps.is_empty()).then(|| gaps.join("; ")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; "),
        ),
    };
    info!(
        event = "toimija.sessions.listed",
        total = all.len(),
        worktrees = checkouts.len(),
        warnings = warnings.len(),
        unreadable = unreadable.len()
    );
    Ok(SessionsReport {
        sessions,
        warnings,
        coverage,
        finished_worktrees: Vec::new(),
        elsewhere,
        by_work: true,
        held,
        finished_partial: false,
    })
}

/// The folders a session uses or names: the working copy its marker is in,
/// the folder its marker says it works in, and each declared scope path,
/// resolved from where it works ([`resolve_scope`]) — a catch-all the W-8
/// bound refuses names nothing and is left out here, said in the warnings.
fn used_by(view: &SessionView) -> impl Iterator<Item = PathBuf> + '_ {
    let worktree = view.marker.worktree.trim();
    let said = (!worktree.is_empty()).then(|| canonical(Path::new(worktree)));
    view.folder
        .clone()
        .into_iter()
        .chain(said)
        .chain(scoped(view))
}

/// The places a session's declared scope names, each resolved from where it
/// works ([`resolve_scope`]); a catch-all the W-8 bound refuses names nothing
/// and is not among them.
fn scoped(view: &SessionView) -> impl Iterator<Item = PathBuf> + '_ {
    let base = base_of(view);
    view.marker
        .scope
        .iter()
        .filter_map(move |scope| resolve_scope(scope, base.as_deref()))
}

/// Where a session works, for resolving its relative scope paths: the
/// working copy its marker is in, else the folder its marker names.
fn base_of(view: &SessionView) -> Option<PathBuf> {
    let worktree = view.marker.worktree.trim();
    view.folder
        .clone()
        .or_else(|| (!worktree.is_empty()).then(|| PathBuf::from(worktree)))
}

/// How a declared scope entry resolves for a session working in `base` (W-8,
/// ratified 2026-12-29 after the session-overlap incident of that day).
enum ScopeResolution {
    /// A place on disk.
    Place(PathBuf),
    /// Names nothing for an ordinary reason: a blank entry, or a relative
    /// one with no base to take it from.
    None,
    /// A catch-all the W-8 bound refuses: it names nothing, and the reason
    /// is said in the listing's warnings, never silent.
    Refused(String),
}

/// One declared scope entry as a place on disk, or the reason it names
/// nothing. The W-8 bound ([`catch_all_rejection`]) applies to catch-all
/// entries — ones that resolve to the folder the session works in or to a
/// folder above it.
fn resolve_entry(scope: &str, base: Option<&Path>) -> ScopeResolution {
    let Some(place) = declared_place(scope, base) else {
        return ScopeResolution::None;
    };
    // The bound needs the declaring folder; with none, the entry stands as
    // resolved (an absolute path, since a relative one found no base).
    let Some(base) = base.map(canonical) else {
        return ScopeResolution::Place(place);
    };
    if base.starts_with(&place)
        && let Some(reason) = catch_all_rejection(&base, &place)
    {
        debug!(
            event = "toimija.session.scope_catch_all_refused",
            scope = %scope,
            reason = %reason
        );
        return ScopeResolution::Refused(reason);
    }
    ScopeResolution::Place(place)
}

/// A declared scope path as a place on disk (W-8): `~` from HOME, a relative
/// one taken from `base`, then [`canonical`], and the W-8 bound on catch-all
/// entries ([`catch_all_rejection`]). `None` when the entry names nothing: a
/// blank one, a relative one with no base, or a catch-all the bound refuses —
/// each said in the listing's warnings, never silent.
pub(crate) fn resolve_scope(scope: &str, base: Option<&Path>) -> Option<PathBuf> {
    match resolve_entry(scope, base) {
        ScopeResolution::Place(place) => Some(place),
        ScopeResolution::None | ScopeResolution::Refused(_) => None,
    }
}

/// The declared path as a place on disk before the W-8 bound: `~` from HOME,
/// a relative one taken from `base`, then [`canonical`]. `None` for a blank
/// entry or a relative one with no base. Spaces at either end may be part of
/// a folder's name: only a blank path names nothing.
fn declared_place(scope: &str, base: Option<&Path>) -> Option<PathBuf> {
    if scope.trim().is_empty() {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = match (scope.strip_prefix('~'), &home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(scope),
    };
    let path = if path.is_absolute() {
        path
    } else {
        base?.join(path)
    };
    Some(canonical(&path))
}

/// The W-8 bound on a catch-all scope entry, ratified 2026-12-29 after the
/// session-overlap incident: a catch-all — an entry that resolves to the
/// folder the session works in or to a folder above it — must not swallow
/// sibling repositories. It names nothing, and the reason is said, when
///
/// 1. it reaches above the repository the session works in: the nearest
///    folder at or above the base holding a `.git` entry exists and lies
///    strictly inside the resolved place; or
/// 2. the resolved place directly holds a git repository — a direct child
///    with a `.git` entry, file or directory. A folder that holds sibling
///    repositories is a workspace, not a workplace: in the incident the
///    accidental empty `.git` at the workspace root let `.` resolve to the
///    folder holding every repository, so the overlap warning named them
///    all. An empty `.git` changes nothing here — the bound looks at what
///    the place holds, not at whether the place looks like a repository.
///
/// A place that cannot be read is refused too, fail-closed: it cannot be
/// proven to hold no sibling repository. So is a child that cannot be
/// inspected — an iteration error or a metadata error other than "no such
/// entry" (a permission denial, say) refuses the catch-all rather than
/// reading as "no repository here". Both sides are canonical, and the
/// caller has checked that `base.starts_with(place)`. File reads only; no
/// git process. Bound, stated honestly: clause 2 looks at direct children
/// only, so a place holding repositories only deeper down is not caught.
fn catch_all_rejection(base: &Path, place: &Path) -> Option<String> {
    // 1. Above the declaring repository.
    if let Some(repo) = declaring_repository(base)
        && repo != place
        && repo.starts_with(place)
    {
        return Some(format!(
            "the catch-all reaches above the repository the session works in: {} lies above {}",
            crate::path_codec::display(place),
            crate::path_codec::display(&repo)
        ));
    }
    // 2. The place directly holds a sibling repository — or cannot be read
    //    or inspected well enough to prove it does not. Fail-closed: an
    //    entry that cannot be listed, or a child whose `.git` cannot be
    //    stated, refuses the catch-all; only "no such entry" (or a child
    //    that is not a directory, which cannot hold one) reads as absence.
    let unreadable = || {
        format!(
            "the catch-all's folder {} cannot be read or inspected, so it cannot be proven to \
             hold no sibling repository",
            crate::path_codec::display(place)
        )
    };
    match fs::read_dir(place) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    return Some(unreadable());
                };
                let child = entry.path();
                match fs::symlink_metadata(child.join(".git")) {
                    Ok(_) => {
                        return Some(format!(
                            "the catch-all names a folder that directly holds a sibling repository: \
                             {} holds {}",
                            crate::path_codec::display(place),
                            crate::path_codec::display(&child)
                        ));
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) => {}
                    Err(_) => return Some(unreadable()),
                }
            }
            None
        }
        Err(_) => Some(unreadable()),
    }
}

/// The repository a session working in `base` declares its catch-alls in:
/// the nearest folder at or above `base` holding a `.git` entry, file or
/// directory. File reads only; no git process. `None` outside any repository.
fn declaring_repository(base: &Path) -> Option<PathBuf> {
    base.ancestors()
        .find(|dir| fs::symlink_metadata(dir.join(".git")).is_ok())
        .map(Path::to_path_buf)
}

/// The path with symlinks and `..` resolved as the file system would: each
/// part that exists is resolved before the `..` after it is taken (so
/// `link/..` is the folder above where `link` points), and the parts past
/// the last one that exists are taken as written. Two spellings of one place
/// compare equal.
fn canonical(path: &Path) -> PathBuf {
    use std::path::Component;
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    let mut out = PathBuf::new();
    // How many parts at the end of `out` are not on disk: such a part is no
    // symlink, so a `..` after it takes it away as written.
    let mut unreal = 0usize;
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
                unreal = unreal.saturating_sub(1);
            }
            Component::Normal(name) => {
                out.push(name);
                if unreal > 0 {
                    unreal += 1;
                } else {
                    match fs::canonicalize(&out) {
                        Ok(resolved) => out = resolved,
                        Err(_) => unreal = 1,
                    }
                }
            }
        }
    }
    out
}

/// One folder's markers, read: the sessions not provably over, newest first,
/// and what could not be read.
struct Views {
    views: Vec<SessionView>,
    unreadable: Vec<String>,
}

/// One working copy's markers, read, or the sessions folder named as a gap
/// when it cannot be listed.
fn views_or_gap(runner: &dyn CommandRunner, dir: &Path) -> Views {
    match read_views(runner, dir) {
        Ok(scan) => scan,
        Err(error) => Views {
            views: Vec::new(),
            unreadable: vec![format!(
                "{} ({:#})",
                dir.join(SESSIONS_SUBDIR).display(),
                error.root_cause()
            )],
        },
    }
}

fn read_views(runner: &dyn CommandRunner, root: &Path) -> Result<Views> {
    let now = now_secs();
    let mut views = Vec::new();
    let scan = read_markers(root)?;
    for (_dir, marker) in scan.markers {
        let pid_check = check_marker(runner, root, &marker);
        debug!(
            event = "toimija.session.liveness_checked",
            id = %marker.id,
            pid = marker.pid,
            pid_check = ?pid_check
        );
        if pid_check == PidCheck::Dead {
            continue;
        }
        let liveness = liveness(&marker, now);
        views.push(SessionView {
            marker,
            liveness,
            pid_check,
            work: None,
            folder: None,
        });
    }
    // Stable order: newest first by start time, then id.
    views.sort_by(|a, b| {
        b.marker
            .started_at
            .cmp(&a.marker.started_at)
            .then_with(|| a.marker.id.cmp(&b.marker.id))
    });
    Ok(Views {
        views,
        unreadable: scan.unreadable,
    })
}

/// Why the folders sessions hold cannot be known whole.
fn unreadable_reason(count: usize) -> String {
    format!("{count} session marker(s) unreadable, and any of them may name a worktree")
}

/// How every unreadable marker is named in the warnings.
const UNREADABLE: &str = "session marker unreadable: ";

/// A sibling that cannot be read is a blind spot, never a quiet absence: the
/// human sees which marker is broken instead of a shorter listing.
fn unreadable_warnings(unreadable: &[String]) -> impl Iterator<Item = Warning> + '_ {
    unreadable.iter().map(|unreadable| Warning {
        severity: Severity::Warning,
        message: format!("{UNREADABLE}{unreadable}"),
    })
}

fn scan_coverage(unreadable: usize) -> Coverage {
    if unreadable == 0 {
        Coverage::available(MARKER_SCAN_SOURCE)
    } else {
        Coverage::degraded(
            MARKER_SCAN_SOURCE,
            format!(
                "{unreadable} session marker(s) unreadable; the listing may be missing a live \
                 sibling"
            ),
        )
    }
}

/// Remove the session directories under `root` whose marker's process is
/// provably gone: sessions whose `run` was killed before it could remove its
/// own marker. A marker that cannot be read, or whose probe gives no certain
/// answer, is kept: removal demands proof. This process's own marker is never
/// probed. Returns how many were removed.
pub fn prune_ended(runner: &dyn CommandRunner, root: &Path) -> Result<usize> {
    let mut removed = 0;
    let scan = read_markers(root)?;
    // Kept unreadable markers are said, not silent: removal demands proof,
    // and a marker whose id disagrees with its directory is never removed
    // (WP-08B TOI-001, ratified 2026-12-27).
    for kept in &scan.unreadable {
        warn!(
            event = "toimija.session.prune_kept_unreadable",
            marker = %kept
        );
    }
    for (dir, marker) in scan.markers {
        if marker.pid == std::process::id() {
            continue;
        }
        if check_marker(runner, root, &marker) != PidCheck::Dead {
            continue;
        }
        crate::owned::remove_dir(root, &dir)?;
        removed += 1;
        info!(event = "toimija.session.pruned", session = %marker.id, pid = marker.pid);
    }
    Ok(removed)
}

/// The coverage source label for the sibling-marker scan.
const MARKER_SCAN_SOURCE: &str = "session marker scan (.toimija/sessions/*/session.json)";

/// The result of scanning `.toimija/sessions/`: the markers that parsed, and a
/// safe diagnostic for each one that did not. Unreadable is not the same as
/// absent — a directory without a `session.json` is not a
/// session, but a marker that exists and cannot be read is a blind spot.
struct MarkerScan {
    markers: Vec<(PathBuf, SessionMarker)>,
    unreadable: Vec<String>,
}

/// Read and parse all `session.json` markers, each with the session directory
/// it was found in. Missing directory → empty scan.
fn read_markers(root: &Path) -> Result<MarkerScan> {
    let dir = root.join(SESSIONS_SUBDIR);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MarkerScan {
                markers: Vec::new(),
                unreadable: Vec::new(),
            });
        }
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", dir.display()));
        }
    };
    let mut markers = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let entry = entry?;
        let marker_path = entry.path().join("session.json");
        let raw = match fs::read_to_string(&marker_path) {
            Ok(raw) => raw,
            // No marker in this directory: not a session, skip quietly.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                debug!(
                    event = "toimija.session.marker_unreadable",
                    path = %marker_path.display(),
                    error = %error
                );
                unreadable.push(format!(
                    "{} (read error: {})",
                    marker_path.display(),
                    error.kind()
                ));
                continue;
            }
        };
        match serde_json::from_str::<SessionMarker>(&raw) {
            Ok(marker) => {
                // WP-08B TOI-001 (ratified 2026-12-27): a marker whose
                // recorded id disagrees with its directory joins the
                // unreadable class — listed as a said gap under neither
                // identity, and never pruned. The directory is named by the
                // session id, so the two must agree.
                let dir_name = entry.file_name().to_string_lossy().into_owned();
                if marker.id != dir_name {
                    debug!(
                        event = "toimija.session.marker_mismatch",
                        path = %marker_path.display(),
                        directory = %dir_name,
                        found = %marker.id
                    );
                    unreadable.push(format!(
                        "{} (marker id {} does not match its directory {dir_name})",
                        marker_path.display(),
                        marker.id
                    ));
                    continue;
                }
                markers.push((entry.path(), marker));
            }
            Err(error) => {
                debug!(
                    event = "toimija.session.marker_unreadable",
                    path = %marker_path.display(),
                    error = %error
                );
                unreadable.push(format!("{} (malformed JSON)", marker_path.display()));
            }
        }
    }
    // read_dir order is platform-arbitrary; sort so diagnostics are stable.
    unreadable.sort();
    Ok(MarkerScan {
        markers,
        unreadable,
    })
}

/// Resolve the liveness of a session whose process is not provably gone,
/// from when its `run` last stamped the marker. Pure, so the transition is
/// unit-tested without touching the OS or the clock. A marker with no stamp
/// falls back to `started_at`.
pub fn liveness(marker: &SessionMarker, now_secs: u64) -> Liveness {
    let last_seen = marker.last_seen_at.unwrap_or(marker.started_at);
    if now_secs.saturating_sub(last_seen) > STALE_AFTER_SECS {
        Liveness::Stale
    } else {
        Liveness::Active
    }
}

/// The D-03 state of a listed session (CL-02-T T-4): three-valued liveness
/// is preserved — an unknown pid probe is `unknown`, a stale heartbeat is
/// `pending`, and neither is ever `absent`: a listed session exists. The
/// exact token mapping is a per-consumer policy choice (the contract's OQ-6
/// remains open); this is the ratified T-4 default. No v1 surface consumes
/// it yet — the D-03 state rides on new or shadow readers alone (X-3).
#[allow(dead_code)] // the D-03 state rides on new or shadow readers alone (X-3)
pub fn d03_state(liveness: Liveness, pid_check: PidCheck) -> crate::coverage::State {
    use crate::coverage::State;
    match (liveness, pid_check) {
        // The probe gave no certain answer: the fact is unknown, whatever
        // the heartbeat says.
        (_, PidCheck::Unknown) => State::Unknown,
        // The process is alive but the heartbeat is overdue: pending, never
        // absent — the session may still be working.
        (Liveness::Stale, _) => State::Pending,
        (Liveness::Active, PidCheck::Alive) => State::Readable,
        // A listed session is never `dead` (dead markers are left out of the
        // listing), but the mapping is total and never `absent`.
        (Liveness::Active, PidCheck::Dead) => State::Unknown,
    }
}

/// Whether the session marker's process is provably gone: a `run` killed
/// before it could remove its marker. This process's own marker is never
/// probed. Only `Dead` counts; an unanswered probe proves nothing.
pub fn process_gone(cwd: &Path, marker: &SessionMarker) -> bool {
    marker.pid != std::process::id()
        && check_marker(&crate::command::ProcessCommandRunner, cwd, marker) == PidCheck::Dead
}

/// Whether a marker's own process is alive: its pid probed with `kill -0`,
/// then, when the marker recorded when that process started, the start of the
/// process holding the pid now. A pid outlives its process and is handed to
/// another; a live pid that started at another time is that other process, so
/// the session's own is provably gone (`Dead`), whatever `kill -0` answered.
fn check_marker(runner: &dyn CommandRunner, cwd: &Path, marker: &SessionMarker) -> PidCheck {
    same_process(check_pid(runner, cwd, marker.pid), marker.pid_start, || {
        process_start(marker.pid)
    })
}

/// The probe's verdict, unless the pid is held by a process that started at
/// another time than the one recorded. Pure, so the decision is unit-tested
/// without real processes. Only two known, different starts prove another
/// process; a start that cannot be read leaves the probe's verdict as it was.
fn same_process(
    probed: PidCheck,
    recorded: Option<u64>,
    current: impl FnOnce() -> Option<u64>,
) -> PidCheck {
    if probed == PidCheck::Dead {
        return probed;
    }
    match (recorded, recorded.and_then(|_| current())) {
        (Some(recorded), Some(now)) if recorded != now => PidCheck::Dead,
        _ => probed,
    }
}

/// When process `pid` started, as the operating system records it, read
/// without starting a process: an opaque token, compared only for equality
/// with one read on the same machine. `None` where it cannot be read (no such
/// process, or a platform without a reader).
///
/// - Linux: `starttime` from `/proc/<pid>/stat`, clock ticks after boot.
/// - macOS: `kp_proc.p_starttime` from `sysctl(KERN_PROC_PID)`, in
///   microseconds since the epoch. The sysctl answers for any user's process.
pub fn process_start(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        proc_stat_start(&stat)
    }
    #[cfg(target_os = "macos")]
    {
        macos_process_start(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Field 22 of `/proc/<pid>/stat`, `starttime`. Field 2, the command name, is
/// in parentheses and may itself hold spaces and parentheses, so the fields
/// are counted from the last `)`: field 3 is the first after it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_stat_start(stat: &str) -> Option<u64> {
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(22 - 3)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn macos_process_start(pid: u32) -> Option<u64> {
    // `struct kinfo_proc` opens with `kp_proc.p_un`, a union whose
    // `__p_starttime` is a `struct timeval` (`tv_sec: i64`, `tv_usec: i32`).
    // libc does not declare the struct, so the answer is read as bytes; the
    // whole struct is 648 bytes, and an absent pid answers with none.
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        libc::c_int::try_from(pid).ok()?,
    ];
    let mut buffer = [0u8; 1024];
    let mut size = buffer.len();
    // SAFETY: `mib` names four levels; `buffer` is writable for `size` bytes,
    // and the kernel writes at most `size` bytes and stores the count in it.
    let status = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size < 16 {
        return None;
    }
    let seconds = i64::from_ne_bytes(buffer[0..8].try_into().ok()?);
    let micros = i32::from_ne_bytes(buffer[8..12].try_into().ok()?);
    u64::try_from(seconds)
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(u64::try_from(micros).ok()?)
}

/// Best-effort process liveness via `kill -0 <pid>`. Routed through the runner
/// so it is mockable in tests. `LC_ALL=C` pins the probe's diagnostics to the
/// untranslated strerror text so classification does not depend on the host
/// locale. Alone, a recycled pid can mislead it — awareness, not authority —
/// which [`check_marker`] corrects where the marker recorded its process start;
/// the answer is honest about what it proved (see [`PidCheck`]).
fn check_pid(runner: &dyn CommandRunner, cwd: &Path, pid: u32) -> PidCheck {
    let pid = pid.to_string();
    let result = runner.run_with_env(
        cwd,
        "kill",
        &["-0", &pid],
        &[("LC_ALL", std::ffi::OsStr::new("C"))],
    );
    classify_kill_probe(result)
}

/// Classify a `kill -0` probe result. Pure, so the ESRCH/EPERM/unknown
/// distinctions are unit-tested without spawning processes.
///
/// Exit 0 proves the process exists. A nonzero exit is ambiguous — `kill`
/// exits 1 for both ESRCH and EPERM — so the verdict comes from the strerror
/// text on stderr: "no such process" (ESRCH) is the only phrase that proves
/// death, "not permitted" (EPERM) proves life under another user, and
/// anything else — including a probe that failed to spawn — is `Unknown`.
fn classify_kill_probe(result: std::io::Result<CommandOutput>) -> PidCheck {
    let output = match result {
        Ok(output) => output,
        Err(_) => return PidCheck::Unknown,
    };
    if output.status == 0 {
        return PidCheck::Alive;
    }
    let stderr = output.stderr_lossy().to_ascii_lowercase();
    if stderr.contains("no such process") {
        PidCheck::Dead
    } else if stderr.contains("not permitted") {
        PidCheck::Alive
    } else {
        PidCheck::Unknown
    }
}

/// Advisory overlap detection across the session set.
///
/// Every warning here is **descriptive** — it reports a situation ("two live
/// sessions on the same branch"), never an instruction ("codex should stop"). A
/// prescriptive warning would be one step from assignment, the line Toimija does
/// not cross: it coordinates visibility, not decisions. The human reads these and
/// decides; Toimija only makes the situation visible. Alongside the overlaps, a
/// declared catch-all scope entry that the W-8 bound refuses
/// ([`catch_all_rejection`]) is said here — it names nothing, and silence would
/// read as absence.
fn overlap_warnings(sessions: &[SessionView]) -> Vec<Warning> {
    let live: Vec<&SessionView> = sessions
        .iter()
        .filter(|view| view.liveness == Liveness::Active)
        .collect();
    let mut warnings = Vec::new();

    // Multiple live sessions on the same branch — and, among them, any that
    // declared no intent (you can see who is here, but not why).
    // The branch is the work its worktree has checked out now, for a session
    // read from a clone (none when HEAD is detached there); the one it started
    // on only for a session no clone was read for.
    for (branch, group) in group_live_by(&live, |view| match view.folder {
        Some(_) => view.work.clone(),
        None => view.work.clone().or_else(|| view.marker.branch.clone()),
    }) {
        if group.len() < 2 {
            continue;
        }
        warnings.push(Warning {
            severity: Severity::Warning,
            message: format!(
                "{} live sessions on branch {branch}: {}",
                group.len(),
                join_labels(&group)
            ),
        });
        for view in group.iter().filter(|view| view.marker.intent.is_none()) {
            warnings.push(Warning {
                severity: Severity::Info,
                message: format!(
                    "{} shares branch {branch} but declared no intent",
                    session_label(view)
                ),
            });
        }
    }

    // Multiple live sessions in the very same worktree — sharing one working
    // tree, where edits are unattributable, not merely a branch name. Markers
    // written before the `worktree` field default to "" — skip those rather than
    // group every old marker together as a false "same worktree" overlap.
    for (worktree, group) in group_live_by(&live, |view| {
        let worktree = view.marker.worktree.trim();
        (!worktree.is_empty()).then(|| worktree.to_string())
    }) {
        if group.len() >= 2 {
            warnings.push(Warning {
                severity: Severity::Warning,
                message: format!(
                    "{} live sessions share worktree {worktree}: {}",
                    group.len(),
                    join_labels(&group)
                ),
            });
        }
    }

    // Live sessions whose declared scopes intersect — exactly or by nesting
    // (`src` and `src/lib.rs` overlap). Component-aware, so `src` does not match
    // `src2`.
    for (index, first) in live.iter().enumerate() {
        for second in live.iter().skip(index + 1) {
            let shared = overlapping_scopes(first, second);
            if !shared.is_empty() {
                warnings.push(Warning {
                    severity: Severity::Warning,
                    message: format!(
                        "{} and {} declare overlapping scope: {}",
                        session_label(first),
                        session_label(second),
                        shared.join(", ")
                    ),
                });
            }
        }
    }

    // W-8: a declared catch-all the bound refuses names nothing — said here,
    // never silent, and never compared as written.
    for view in &live {
        let base = base_of(view);
        for scope in &view.marker.scope {
            if let ScopeResolution::Refused(reason) = resolve_entry(scope, base.as_deref()) {
                warnings.push(Warning {
                    severity: Severity::Warning,
                    message: format!(
                        "{} declares catch-all scope {:?}: {} — it names nothing",
                        session_label(view),
                        scope,
                        reason
                    ),
                });
            }
        }
    }

    // The same agent program live in more than one session.
    for (agent, group) in group_live_by(&live, |view| Some(view.agent_label().to_string())) {
        if group.len() >= 2 {
            warnings.push(Warning {
                severity: Severity::Info,
                message: format!(
                    "agent {agent} is live in {} sessions: {}",
                    group.len(),
                    group
                        .iter()
                        .map(|view| view.marker.id.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
    }

    // Sessions whose process is not provably gone, but whose `run` has not
    // stamped the marker within the window.
    for view in sessions
        .iter()
        .filter(|view| view.liveness == Liveness::Stale)
    {
        warnings.push(Warning {
            severity: Severity::Warning,
            message: format!(
                "{} is open but has not been seen for 90 minutes (its `toimija run` is stopped, or runs where this machine cannot see it)",
                session_label(view)
            ),
        });
    }

    warnings
}

/// Group the live sessions by a string key (skipping any with no key), in a
/// deterministic key-sorted order so the rendered warnings are stable.
fn group_live_by<'a>(
    live: &[&'a SessionView],
    key: impl Fn(&SessionView) -> Option<String>,
) -> BTreeMap<String, Vec<&'a SessionView>> {
    let mut groups: BTreeMap<String, Vec<&'a SessionView>> = BTreeMap::new();
    for view in live {
        if let Some(group_key) = key(view) {
            groups.entry(group_key).or_default().push(view);
        }
    }
    groups
}

/// Declared-scope pairs that intersect, as the actual places on disk they
/// resolve to (W-8): one place named once, nested places as "broad ⊃ narrow".
/// Each path is taken from where its session works ([`resolve_scope`]), so
/// the same relative path in two worktrees is two places, and a relative and
/// an absolute path to one file are one — named as that one place, not as the
/// two spellings, so a warning never names a catch-all's reach instead of the
/// place that actually conflicts. An entry that names nothing — blank, a
/// relative path with no base, or a catch-all the W-8 bound refuses — is left
/// out of the comparison and said in the listing's warnings, never compared
/// as written (a refused `.` compared as written would pair with any other
/// `.`). Paths are rendered escaped ([`crate::path_codec::display`]), so a
/// hand-written marker cannot forge a warning line. `Path::starts_with` makes
/// the match component-aware — `src` overlaps `src/lib.rs` but not `src2`.
/// Order-stable and de-duplicated.
fn overlapping_scopes(first: &SessionView, second: &SessionView) -> Vec<String> {
    let places = |view: &SessionView| -> Vec<PathBuf> {
        let base = base_of(view);
        view.marker
            .scope
            .iter()
            .filter_map(|scope| match resolve_entry(scope, base.as_deref()) {
                ScopeResolution::Place(place) => Some(place),
                ScopeResolution::None | ScopeResolution::Refused(_) => None,
            })
            .collect()
    };
    let mut shared = std::collections::BTreeSet::new();
    // Each side's places are resolved once, outside the pair loop: a
    // catch-all entry's bound reads the directory, and re-resolving the
    // second session per path of the first would repeat that scan.
    let first_places = places(first);
    let second_places = places(second);
    for pa in &first_places {
        for pb in &second_places {
            if pa == pb {
                shared.insert(crate::path_codec::display(pa));
            } else if pa.starts_with(pb) {
                // `pa` is the deeper path; `pb` is the broader one.
                shared.insert(format!(
                    "{} ⊃ {}",
                    crate::path_codec::display(pb),
                    crate::path_codec::display(pa)
                ));
            } else if pb.starts_with(pa) {
                shared.insert(format!(
                    "{} ⊃ {}",
                    crate::path_codec::display(pa),
                    crate::path_codec::display(pb)
                ));
            }
        }
    }
    shared.into_iter().collect()
}

/// "agent (id)" — how a session is named inside a warning message.
fn session_label(view: &SessionView) -> String {
    format!("{} ({})", view.agent_label(), view.marker.id)
}

fn join_labels(group: &[&SessionView]) -> String {
    group
        .iter()
        .map(|view| session_label(view))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The schema ID of the versioned sessions document (CL-02-T T-5, the
/// owner's OQ-5 answer 2026-12-28): `toimija-sessions.v1`. Consumers
/// dual-read the unversioned document (no `schema` field) and this one —
/// vessa (`src/cockpit.rs`), leon (`src/ui/live.rs`) and ohjaa
/// (`src/scan.rs`) all landed that read; a document naming any other schema
/// is refused by them, never parsed field by field.
pub const SESSIONS_SCHEMA: &str = "toimija-sessions.v1";

/// The env opt-in shadow gate for the versioned document (T-5, X-2): default
/// off; `=1` emits `schema: toimija-sessions.v1`. Mirrors sykli's
/// `SYKLI_COMMIT_STATUS_V2=1`. The default producer switch stays a separate
/// explicit decision.
pub const SESSIONS_SCHEMA_ENV: &str = "TOIMIJA_SESSIONS_V1";

/// Whether the versioned sessions document is emitted (T-5): the env opt-in
/// shadow, default off. Read at the command surface, never deep in a reader,
/// so tests pass the choice explicitly.
pub fn sessions_schema_shadow() -> bool {
    std::env::var_os(SESSIONS_SCHEMA_ENV).is_some_and(|value| value == "1")
}

/// The sessions document as JSON. Default (shadow off): byte-identical to
/// today — the unversioned document every consumer dual-reads. Shadow on:
/// the same document with `schema: toimija-sessions.v1` added and nothing
/// else changed, so a dual-reading consumer sees the same fields.
pub fn report_json(report: &SessionsReport, versioned: bool) -> Result<String, serde_json::Error> {
    if !versioned {
        return serde_json::to_string_pretty(report);
    }
    #[derive(serde::Serialize)]
    struct Versioned<'a> {
        schema: &'static str,
        #[serde(flatten)]
        report: &'a SessionsReport,
    }
    serde_json::to_string_pretty(&Versioned {
        schema: SESSIONS_SCHEMA,
        report,
    })
}

/// Render the report as the default human-readable listing: live sessions
/// first, then stale, then a `WARNINGS` block. A clone's sessions are grouped
/// by work: this worktree's first, then the other worktrees' by branch, then
/// the sessions outside any repository that name it in scope. No session → a
/// single honest line (`empty`) so the agent knows it was answered, not
/// skipped.
pub fn render_text(report: &SessionsReport, empty: &str) -> String {
    let mut out = String::new();
    if report.sessions.is_empty() && report.elsewhere.is_empty() {
        // What could not be read may hold a session: never "none" then.
        if report.coverage.status == crate::coverage::CoverageStatus::Available {
            out.push_str(empty);
        } else {
            out.push_str(
                "No open sessions were found, but not every session marker could be read: \
                 the listing is partial (see WARNINGS).",
            );
        }
        out.push('\n');
    }
    let now = now_secs();
    let listed = report.sessions.iter().map(|view| (view, None)).chain(
        report
            .elsewhere
            .iter()
            .map(|other| (&other.view, Some(other.found))),
    );
    for (heading, want) in [("LIVE", Liveness::Active), ("STALE", Liveness::Stale)] {
        let group: Vec<(&SessionView, Option<Found>)> = listed
            .clone()
            .filter(|(view, _)| view.liveness == want)
            .collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(heading);
        out.push('\n');
        if !report.by_work {
            for (view, _) in group {
                render_session(&mut out, view, "  ", "worktree", now, true);
            }
            out.push('\n');
            continue;
        }
        let mut last: Option<String> = None;
        for (view, found) in group {
            let title = match (found, &view.work) {
                (Some(Found::Scope), _) => {
                    "outside any repository, naming this repository in scope".to_string()
                }
                (None, Some(work)) => format!("work {work} (here)"),
                (None, None) => "no branch (HEAD names none), here".to_string(),
                (Some(Found::Worktree), Some(work)) => format!("work {work}"),
                (Some(Found::Worktree), None) => "no branch (HEAD names none)".to_string(),
            };
            if last.as_ref() != Some(&title) {
                out.push_str(&format!("  {title}\n"));
                last = Some(title);
            }
            let place = if found == Some(Found::Scope) {
                "folder"
            } else {
                "worktree"
            };
            render_session(&mut out, view, "    ", place, now, false);
        }
        out.push('\n');
    }
    let finished = crate::worktrees::render_text(&report.finished_worktrees);
    if !finished.is_empty() {
        if !out.is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(&finished);
        out.push('\n');
    }
    if !report.warnings.is_empty() {
        out.push_str("WARNINGS\n");
        for warning in &report.warnings {
            out.push_str(&format!("  - {}\n", warning.message));
        }
    }
    out
}

/// One session's lines under `indent`: its agent and id, then where it
/// works, why, what it declared, and when it started and was last seen.
/// Everything the marker declares is rendered escaped ([`escape_text`]):
/// a hand-written marker's text stays visible but can neither forge a line
/// nor carry a terminal escape into the listing.
///
/// [`escape_text`]: crate::path_codec::escape_text
fn render_session(
    out: &mut String,
    view: &SessionView,
    indent: &str,
    place: &str,
    now: u64,
    with_branch: bool,
) {
    let m = &view.marker;
    let escape = crate::path_codec::escape_text;
    out.push_str(&format!(
        "{indent}{}  {}\n",
        escape(view.agent_label()),
        escape(&m.id)
    ));
    // As declared, and only where declared: no line is no claim.
    if let Some(name) = &m.name {
        out.push_str(&format!("{indent}  name: {}\n", escape(name)));
    }
    if let Some(role) = &m.role {
        out.push_str(&format!("{indent}  role: {}\n", escape(role)));
    }
    if with_branch {
        out.push_str(&format!(
            "{indent}  branch: {}\n",
            escape(m.branch.as_deref().unwrap_or("unknown"))
        ));
    }
    out.push_str(&format!("{indent}  {place}: {}\n", escape(&m.worktree)));
    out.push_str(&format!(
        "{indent}  intent: {}\n",
        escape(m.intent.as_deref().unwrap_or("unknown"))
    ));
    let scope = if m.scope.is_empty() {
        "unknown".to_string()
    } else {
        m.scope
            .iter()
            .map(|path| escape(path))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str(&format!("{indent}  scope: {scope}\n"));
    out.push_str(&format!(
        "{indent}  started: {} ago\n",
        humanize_age(now.saturating_sub(m.started_at))
    ));
    if let Some(last_seen) = m.last_seen_at {
        out.push_str(&format!(
            "{indent}  seen: {} ago\n",
            humanize_age(now.saturating_sub(last_seen))
        ));
    }
}

/// Coarse, dependency-free humanizing of a duration in seconds. Awareness only
/// needs "12m", not calendar precision.
fn humanize_age(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Seconds since the Unix epoch; 0 if the clock is before the epoch.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(id: &str, started_at: u64) -> SessionMarker {
        SessionMarker {
            id: id.to_string(),
            pid: 4242,
            pid_start: None,
            name: None,
            role: None,
            agent: vec!["codex".to_string()],
            worktree: "/repo".to_string(),
            branch: Some("feat/x".to_string()),
            head: None,
            intent: None,
            scope: Vec::new(),
            started_at,
            last_seen_at: None,
            undelivered: Vec::new(),
        }
    }

    /// Answers every `kill -0` with one exit status and stderr.
    struct ProbeRunner(i32, &'static str);

    impl CommandRunner for ProbeRunner {
        fn run(&self, _cwd: &Path, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            assert_eq!(program, "kill");
            assert_eq!(args, ["-0", "4242"]);
            probe(self.0, self.1)
        }
        fn run_with_env(
            &self,
            cwd: &Path,
            program: &str,
            args: &[&str],
            _env: &[(&str, &std::ffi::OsStr)],
        ) -> std::io::Result<CommandOutput> {
            self.run(cwd, program, args)
        }
    }

    fn write_marker(root: &Path, marker: &SessionMarker) -> PathBuf {
        let dir = root.join(SESSIONS_SUBDIR).join(&marker.id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            serde_json::to_string(marker).unwrap(),
        )
        .unwrap();
        dir
    }

    #[test]
    fn marker_scan_reports_malformed_markers_instead_of_skipping_them() {
        let temp = tempfile::tempdir().unwrap();
        let sessions_dir = temp.path().join(SESSIONS_SUBDIR);
        let good = sessions_dir.join("100-1");
        fs::create_dir_all(&good).unwrap();
        fs::write(
            good.join("session.json"),
            serde_json::to_string(&marker("100-1", 100)).unwrap(),
        )
        .unwrap();
        let bad = sessions_dir.join("100-2");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("session.json"), "{not json").unwrap();
        // A directory without a marker is not a session — quiet skip, not a
        // blind spot.
        fs::create_dir_all(sessions_dir.join("100-3")).unwrap();

        let scan = read_markers(temp.path()).unwrap();

        assert_eq!(scan.markers.len(), 1);
        assert_eq!(scan.markers[0].1.id, "100-1");
        assert_eq!(scan.unreadable.len(), 1);
        assert!(scan.unreadable[0].contains("100-2"));
        assert!(scan.unreadable[0].contains("malformed JSON"));
    }

    /// WP-08B TOI-001 (ratified 2026-12-27): a marker whose id disagrees
    /// with its directory joins the unreadable class — listed under neither
    /// identity, coverage degraded. The cross-check removed, it would be
    /// listed under its internal id and this test goes red.
    #[test]
    fn marker_scan_reports_a_mismatched_id_as_unreadable() {
        let temp = tempfile::tempdir().unwrap();
        let sessions_dir = temp.path().join(SESSIONS_SUBDIR);
        let good = sessions_dir.join("100-1");
        fs::create_dir_all(&good).unwrap();
        fs::write(
            good.join("session.json"),
            serde_json::to_string(&marker("100-1", 100)).unwrap(),
        )
        .unwrap();
        // Directory 100-9 holds a marker recording 100-8.
        let mismatched = sessions_dir.join("100-9");
        fs::create_dir_all(&mismatched).unwrap();
        fs::write(
            mismatched.join("session.json"),
            serde_json::to_string(&marker("100-8", 100)).unwrap(),
        )
        .unwrap();

        let scan = read_markers(temp.path()).unwrap();

        assert_eq!(scan.markers.len(), 1);
        assert_eq!(scan.markers[0].1.id, "100-1");
        assert_eq!(scan.unreadable.len(), 1);
        assert!(scan.unreadable[0].contains("100-9"));
        assert!(scan.unreadable[0].contains("100-8"));
        assert!(scan.unreadable[0].contains("does not match"));
        // Coverage is degraded, so a listing built on it is partial (exit 4).
        assert_eq!(
            scan_coverage(scan.unreadable.len()).status,
            crate::coverage::CoverageStatus::Degraded
        );
    }

    fn probe(status: i32, stderr: &str) -> std::io::Result<CommandOutput> {
        Ok(CommandOutput {
            status,
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    #[test]
    fn report_keeps_process_evidence_and_leaves_out_only_a_provably_ended_session() {
        let temp = tempfile::tempdir().unwrap();
        let mut seen = marker("100-1", 100);
        seen.last_seen_at = Some(now_secs());
        let dir = write_marker(temp.path(), &seen);
        let raw = fs::read_to_string(dir.join("session.json")).unwrap();
        for (status, stderr, expected) in [
            (0, "", Some("alive")),
            (1, "kill: No such process", None),
            (1, "kill: Operation not permitted", Some("alive")),
            (1, "unexpected failure", Some("unknown")),
        ] {
            let report = report(&ProbeRunner(status, stderr), temp.path()).unwrap();
            let json = serde_json::to_value(&report).unwrap();
            match expected {
                Some(pid_check) => {
                    assert_eq!(json["sessions"][0]["liveness"], "active", "{json}");
                    assert_eq!(json["sessions"][0]["pid_check"], pid_check, "{json}");
                }
                // Its process is gone: the session is over, so it is not listed.
                None => assert!(report.sessions.is_empty(), "{json}"),
            }
            // Listing never rewrites or removes a marker.
            assert_eq!(fs::read_to_string(dir.join("session.json")).unwrap(), raw);
        }
    }

    #[test]
    fn prune_removes_only_markers_whose_process_is_provably_gone() {
        let temp = tempfile::tempdir().unwrap();
        let dir = write_marker(temp.path(), &marker("100-1", 100));
        // A directory with no marker, and an unreadable one, are not sessions
        // this can prove ended: they stay.
        let empty = temp.path().join(SESSIONS_SUBDIR).join("100-2");
        fs::create_dir_all(&empty).unwrap();
        let broken = temp.path().join(SESSIONS_SUBDIR).join("100-3");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("session.json"), "{not json").unwrap();

        for (status, stderr) in [
            (0, ""),
            (1, "kill: Operation not permitted"),
            (1, "unexpected failure"),
        ] {
            assert_eq!(
                prune_ended(&ProbeRunner(status, stderr), temp.path()).unwrap(),
                0
            );
            assert!(dir.exists(), "{stderr:?} proves nothing");
        }
        assert_eq!(
            prune_ended(&ProbeRunner(1, "kill: No such process"), temp.path()).unwrap(),
            1
        );
        assert!(!dir.exists());
        assert!(empty.exists() && broken.exists());
    }

    /// WP-08B TOI-001 (ratified 2026-12-27): prune never removes a
    /// mismatched marker, even when its recorded process is provably gone.
    /// The scan cross-check removed, the marker would be pruned and this
    /// test goes red.
    #[test]
    fn prune_keeps_a_mismatched_marker_even_when_its_process_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        // Directory 100-9 holds a marker recording 100-8 (pid 4242).
        let dir = temp.path().join(SESSIONS_SUBDIR).join("100-9");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            serde_json::to_string(&marker("100-8", 100)).unwrap(),
        )
        .unwrap();

        assert_eq!(
            prune_ended(&ProbeRunner(1, "kill: No such process"), temp.path()).unwrap(),
            0
        );
        assert!(dir.exists(), "a mismatched marker is never pruned");
    }

    #[test]
    fn a_session_seen_within_the_window_is_active_and_after_it_stale() {
        let mut m = marker("a", 1_000);
        // No stamp: the start counts.
        assert_eq!(liveness(&m, 1_000 + STALE_AFTER_SECS), Liveness::Active);
        assert_eq!(liveness(&m, 1_000 + STALE_AFTER_SECS + 1), Liveness::Stale);
        // A session open for days whose `run` keeps stamping stays active.
        let now = 1_000 + 30 * STALE_AFTER_SECS;
        m.last_seen_at = Some(now - 60);
        assert_eq!(liveness(&m, now), Liveness::Active);
    }

    #[test]
    fn probe_exit_zero_is_alive() {
        assert_eq!(classify_kill_probe(probe(0, "")), PidCheck::Alive);
    }

    #[test]
    fn only_two_known_different_starts_prove_another_process() {
        use PidCheck::{Alive, Dead, Unknown};
        let unread = || -> Option<u64> { panic!("nothing recorded, nothing to read") };
        // No recorded start (an older marker): the probe decides.
        assert_eq!(same_process(Alive, None, unread), Alive);
        // The same start: the session's own process.
        assert_eq!(same_process(Alive, Some(7), || Some(7)), Alive);
        // Another start: the pid was handed on; EPERM and an unanswered
        // probe are overruled too, since the start was read.
        assert_eq!(same_process(Alive, Some(7), || Some(8)), Dead);
        assert_eq!(same_process(Unknown, Some(7), || Some(8)), Dead);
        // A start that cannot be read proves nothing either way.
        assert_eq!(same_process(Alive, Some(7), || None), Alive);
        assert_eq!(same_process(Unknown, Some(7), || None), Unknown);
        // Dead stays dead without reading anything.
        assert_eq!(same_process(Dead, Some(7), unread), Dead);
    }

    #[test]
    fn proc_stat_start_counts_fields_after_the_command_name() {
        // Field 22 is `starttime`; a command name with spaces and parentheses
        // must not shift the count.
        let fields: Vec<String> = (3..=30).map(|field| field.to_string()).collect();
        let stat = format!("4242 (a (b) c) {}\n", fields.join(" "));
        assert_eq!(proc_stat_start(&stat), Some(22));
        assert_eq!(proc_stat_start("4242 (sh) R 1 2"), None);
        assert_eq!(proc_stat_start("no name"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_process_start_is_stable_and_a_later_process_starts_later() {
        let own = process_start(std::process::id()).expect("own start");
        assert_eq!(process_start(std::process::id()), Some(own));
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let later = process_start(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(later.expect("child start") >= own);
        // A pid above any pid limit has no process.
        assert_eq!(process_start(2_000_000_000), None);
        // On macOS the token is microseconds since the epoch: this process
        // started within the last day, which checks the struct is read right.
        #[cfg(target_os = "macos")]
        {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_micros() as u64;
            assert!(own <= now && now - own < 86_400_000_000, "{own} vs {now}");
        }
    }

    #[test]
    fn probe_pins_the_c_locale() {
        // Classification parses strerror text, so the probe must go through
        // `run_with_env` with LC_ALL=C — a regression to plain `run()` would
        // reintroduce locale-dependent verdicts and pass every other test.
        struct EnvAssertingRunner;

        impl CommandRunner for EnvAssertingRunner {
            fn run(
                &self,
                _cwd: &Path,
                _program: &str,
                _args: &[&str],
            ) -> std::io::Result<CommandOutput> {
                panic!("check_pid must use run_with_env so LC_ALL can be pinned");
            }

            fn run_with_env(
                &self,
                _cwd: &Path,
                program: &str,
                args: &[&str],
                env: &[(&str, &std::ffi::OsStr)],
            ) -> std::io::Result<CommandOutput> {
                assert_eq!(program, "kill");
                assert_eq!(args, ["-0", "4242"]);
                assert!(
                    env.iter()
                        .any(|(key, value)| *key == "LC_ALL" && *value == "C"),
                    "probe must pin LC_ALL=C, got {env:?}"
                );
                Ok(CommandOutput {
                    status: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                })
            }
        }

        assert_eq!(
            check_pid(&EnvAssertingRunner, Path::new("."), 4242),
            PidCheck::Alive
        );
    }

    #[test]
    fn probe_esrch_is_the_only_dead_verdict() {
        // util-linux phrasing.
        assert_eq!(
            classify_kill_probe(probe(
                1,
                "kill: sending signal to 4242 failed: No such process"
            )),
            PidCheck::Dead
        );
        // BSD/macOS phrasing.
        assert_eq!(
            classify_kill_probe(probe(1, "kill: 4242: No such process")),
            PidCheck::Dead
        );
    }

    #[test]
    fn probe_eperm_means_alive_under_another_user() {
        // A sibling session owned by another user answers EPERM.
        // That is proof of existence, not of death.
        assert_eq!(
            classify_kill_probe(probe(1, "kill: 4242: Operation not permitted")),
            PidCheck::Alive
        );
    }

    #[test]
    fn probe_spawn_failure_is_unknown() {
        let error: std::io::Result<CommandOutput> =
            Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(classify_kill_probe(error), PidCheck::Unknown);
    }

    #[test]
    fn probe_unrecognized_diagnostics_are_unknown() {
        // A nonzero exit with no recognizable strerror text proves nothing —
        // fail toward keeping, never toward deleting.
        assert_eq!(classify_kill_probe(probe(1, "")), PidCheck::Unknown);
        assert_eq!(
            classify_kill_probe(probe(1, "kill: something surprising")),
            PidCheck::Unknown
        );
    }

    fn view(
        id: &str,
        agent: &str,
        branch: &str,
        liveness: Liveness,
        intent: Option<&str>,
        scope: &[&str],
    ) -> SessionView {
        SessionView {
            marker: SessionMarker {
                id: id.to_string(),
                pid: 1,
                pid_start: None,
                name: None,
                role: None,
                agent: vec![agent.to_string()],
                worktree: "/repo".to_string(),
                branch: Some(branch.to_string()),
                head: None,
                intent: intent.map(str::to_string),
                scope: scope.iter().map(|s| s.to_string()).collect(),
                started_at: 0,
                last_seen_at: None,
                undelivered: Vec::new(),
            },
            liveness,
            pid_check: PidCheck::Unknown,
            work: None,
            folder: None,
        }
    }

    fn has_message(warnings: &[Warning], needle: &str) -> bool {
        warnings.iter().any(|w| w.message.contains(needle))
    }

    #[test]
    fn lone_live_session_warns_about_nothing() {
        let views = [view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("ship it"),
            &["src/a.rs"],
        )];
        assert!(overlap_warnings(&views).is_empty());
    }

    #[test]
    fn two_live_sessions_on_one_branch_warn_descriptively() {
        let views = [
            view("1-1", "claude", "feat/x", Liveness::Active, Some("a"), &[]),
            view("2-2", "codex", "feat/x", Liveness::Active, Some("b"), &[]),
        ];
        let warnings = overlap_warnings(&views);
        assert!(has_message(&warnings, "live sessions on branch feat/x"));
        // Descriptive, not prescriptive: it names the situation, not an action.
        assert!(!has_message(&warnings, "should"));
    }

    #[test]
    fn unknown_intent_among_branch_siblings_is_flagged() {
        let views = [
            view("1-1", "claude", "feat/x", Liveness::Active, Some("a"), &[]),
            view("2-2", "codex", "feat/x", Liveness::Active, None, &[]),
        ];
        let warnings = overlap_warnings(&views);
        assert!(has_message(
            &warnings,
            "codex (2-2) shares branch feat/x but declared no intent"
        ));
    }

    #[test]
    fn overlapping_declared_scope_warns() {
        let views = [
            view(
                "1-1",
                "claude",
                "feat/x",
                Liveness::Active,
                Some("a"),
                &["src/a.rs", "src/b.rs"],
            ),
            view(
                "2-2",
                "codex",
                "feat/y",
                Liveness::Active,
                Some("b"),
                &["src/b.rs"],
            ),
        ];
        let warnings = overlap_warnings(&views);
        // W-8: the warning names the actual place, resolved — not the
        // spelling each session declared.
        assert!(has_message(
            &warnings,
            "declare overlapping scope: /repo/src/b.rs"
        ));
    }

    #[test]
    fn nested_scope_paths_overlap() {
        // `src` and `src/lib.rs` intersect even though neither string contains
        // the other exactly.
        let views = [
            view(
                "1-1",
                "claude",
                "feat/x",
                Liveness::Active,
                Some("a"),
                &["src"],
            ),
            view(
                "2-2",
                "codex",
                "feat/y",
                Liveness::Active,
                Some("b"),
                &["src/lib.rs"],
            ),
        ];
        let warnings = overlap_warnings(&views);
        assert!(has_message(
            &warnings,
            "overlapping scope: /repo/src ⊃ /repo/src/lib.rs"
        ));
    }

    #[test]
    fn sibling_prefix_paths_do_not_falsely_overlap() {
        // `src` must not match `src2` — component-aware, not string-prefix.
        let views = [
            view(
                "1-1",
                "claude",
                "feat/x",
                Liveness::Active,
                Some("a"),
                &["src"],
            ),
            view(
                "2-2",
                "codex",
                "feat/y",
                Liveness::Active,
                Some("b"),
                &["src2"],
            ),
        ];
        let warnings = overlap_warnings(&views);
        assert!(!has_message(&warnings, "overlapping scope"));
    }

    /// A path that does not exist yet is resolved as the file system would
    /// resolve it: through a symlink before `..`, never `..` first.
    #[cfg(unix)]
    #[test]
    fn a_path_not_there_yet_is_resolved_through_its_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("a/real")).unwrap();
        std::os::unix::fs::symlink(root.join("a/real"), root.join("link")).unwrap();
        // `link/..` is `a`, where the link points, not the folder above it.
        assert_eq!(
            canonical(&root.join("link/../new/file")),
            root.join("a/new/file")
        );
        assert_eq!(canonical(&root.join("link/new")), root.join("a/real/new"));
        assert_eq!(
            canonical(&root.join("gone/../a/./real")),
            root.join("a/real")
        );
        assert_eq!(canonical(Path::new("/w/x/../y")), PathBuf::from("/w/y"));
    }

    /// An empty listing that could not read everything is not an absence:
    /// its first line says the listing is partial.
    #[test]
    fn an_empty_partial_listing_does_not_say_none() {
        let mut report = SessionsReport {
            sessions: Vec::new(),
            warnings: vec![Warning {
                severity: Severity::Warning,
                message: "session marker unreadable: /w/.toimija/sessions/1-1/session.json"
                    .to_string(),
            }],
            coverage: Coverage::degraded(MARKER_SCAN_SOURCE, "1 session marker(s) unreadable"),
            finished_worktrees: Vec::new(),
            elsewhere: Vec::new(),
            by_work: true,
            held: Held::default(),
            finished_partial: false,
        };
        let text = render_text(&report, "No open sessions here.");
        assert!(
            text.starts_with(
                "No open sessions were found, but not every session marker could be read: \
                 the listing is partial (see WARNINGS).\n"
            ),
            "{text}"
        );
        report.coverage = Coverage::available(MARKER_SCAN_SOURCE);
        report.warnings.clear();
        assert_eq!(
            render_text(&report, "No open sessions here."),
            "No open sessions here.\n"
        );
    }

    /// A declared path is the path as declared: spaces at either end are
    /// part of a folder's name, and a session naming such a worktree holds
    /// it. Only a blank path names nothing.
    #[test]
    fn a_scope_path_keeps_its_spaces() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let spaced = root.join(" wt ");
        fs::create_dir_all(&spaced).unwrap();
        let named = spaced.display().to_string();
        assert_eq!(resolve_scope(&named, None), Some(spaced.clone()));
        assert_eq!(resolve_scope("  ", Some(&root)), None);
        let mut holder = view("1-1", "pi", "x", Liveness::Active, Some("a"), &[&named]);
        holder.marker.worktree = root.join("elsewhere").display().to_string();
        let mut held = Held::default();
        held.note(&holder);
        assert!(held.holds(&spaced), "{held:?}");
        assert!(!held.holds(&root.join("wt")), "{held:?}");
    }

    /// A scope path may be written as a person types it: `~` is their home
    /// folder, and a relative one is taken from where the session works.
    /// The pane that picks a project from a session's scope reads it the
    /// same way the rest of Toimija does.
    #[test]
    fn a_scope_path_resolves_home_and_relative() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let under = folder.join("repo");
        fs::create_dir_all(&under).unwrap();
        assert_eq!(resolve_scope("repo", Some(&folder)), Some(under));

        // `~` is the home folder. Nothing is written under it: a path that
        // does not exist is kept as written, so a read-only home is enough.
        let Some(home) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .and_then(|home| home.canonicalize().ok())
        else {
            return;
        };
        let name = format!("toimija-scope-test-{}", std::process::id());
        assert_eq!(
            resolve_scope(&format!("~/{name}"), None),
            Some(home.join(&name))
        );
    }

    /// A git dir kept apart under another name than `.git` does not say
    /// where its main working copy is: from a linked worktree, that copy's
    /// sessions cannot be read, so the listing says so and offers no
    /// removal. A bare clone has no main working copy, and nothing is
    /// missing.
    #[test]
    fn a_main_copy_the_common_git_dir_cannot_name_is_a_gap() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let common = root.join("store/repo.git");
        let linked = root.join("linked");
        fs::create_dir_all(common.join("worktrees/linked")).unwrap();
        fs::create_dir_all(&linked).unwrap();
        fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(common.join("config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(
            common.join("worktrees/linked/gitdir"),
            format!("{}\n", linked.join(".git").display()),
        )
        .unwrap();
        fs::write(common.join("worktrees/linked/commondir"), "../..\n").unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", common.join("worktrees/linked").display()),
        )
        .unwrap();
        let listing = |here: &Path| {
            clone_report(
                &crate::command::ProcessCommandRunner,
                here,
                Some(&common),
                &Outside::Skipped,
            )
            .unwrap()
        };
        let from_linked = listing(&linked);
        assert!(from_linked.held.unknown.is_some(), "{from_linked:?}");
        assert_eq!(
            from_linked.coverage.status,
            crate::coverage::CoverageStatus::Degraded
        );
        // A bare clone: no main working copy to miss.
        fs::write(common.join("config"), "[core]\n\tbare = true\n").unwrap();
        let bare = listing(&linked);
        assert!(bare.held.unknown.is_none(), "{bare:?}");
        assert_eq!(
            bare.coverage.status,
            crate::coverage::CoverageStatus::Available
        );
    }

    /// A worktree the common git dir names but whose entry cannot be read
    /// is a gap: its sessions were never scanned, so coverage says so and no
    /// worktree can be offered for removal.
    #[test]
    fn a_worktree_entry_that_cannot_be_read_is_a_gap() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let common = repo.join(".git");
        fs::create_dir_all(&common).unwrap();
        fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        // `gitdir` should be a file naming the worktree's `.git`; a folder
        // there cannot be read as one.
        fs::create_dir_all(common.join("worktrees/broken/gitdir")).unwrap();
        let report = clone_report(
            &crate::command::ProcessCommandRunner,
            &repo,
            Some(&common),
            &Outside::Skipped,
        )
        .unwrap();
        assert_eq!(
            report.coverage.status,
            crate::coverage::CoverageStatus::Degraded,
            "{report:?}"
        );
        assert!(report.held.unknown.is_some(), "{report:?}");
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.message.contains("worktrees/broken/gitdir")),
            "{report:?}"
        );
    }

    /// Sessions share a branch by the work their worktree has checked out
    /// now, not the branch each started on.
    #[test]
    fn a_shared_branch_is_the_work_checked_out_now() {
        let mut a = view("1-1", "claude", "feat/x", Liveness::Active, Some("a"), &[]);
        let mut b = view("2-2", "codex", "feat/x", Liveness::Active, Some("b"), &[]);
        a.work = Some("feat/a".to_string());
        b.work = Some("feat/b".to_string());
        let warnings = overlap_warnings(&[a.clone(), b.clone()]);
        assert!(
            !has_message(&warnings, "live sessions on branch"),
            "{warnings:?}"
        );
        b.marker.branch = Some("main".to_string());
        b.work = Some("feat/a".to_string());
        let warnings = overlap_warnings(&[a.clone(), b.clone()]);
        assert!(
            has_message(&warnings, "2 live sessions on branch feat/a"),
            "{warnings:?}"
        );
        // Read from a clone with HEAD detached since: no branch now, and the
        // one each started on is not taken in its place.
        for view in [&mut a, &mut b] {
            view.folder = Some(PathBuf::from("/w"));
            view.work = None;
            view.marker.branch = Some("feat/x".to_string());
        }
        let warnings = overlap_warnings(&[a, b]);
        assert!(
            !has_message(&warnings, "live sessions on branch"),
            "{warnings:?}"
        );
    }

    /// A scope path is a place in the folder its session works in: the same
    /// relative path in two worktrees is two places, and a relative and an
    /// absolute path to one file are one.
    #[test]
    fn scopes_are_compared_where_each_session_works() {
        let mut a = view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("a"),
            &["src/lib.rs"],
        );
        let mut b = view(
            "2-2",
            "codex",
            "feat/y",
            Liveness::Active,
            Some("b"),
            &["src/lib.rs"],
        );
        a.marker.worktree = "/w/a".to_string();
        b.marker.worktree = "/w/b".to_string();
        let warnings = overlap_warnings(&[a.clone(), b.clone()]);
        assert!(!has_message(&warnings, "overlapping scope"), "{warnings:?}");

        b.marker.scope = vec!["/w/a/src".to_string()];
        let warnings = overlap_warnings(&[a.clone(), b.clone()]);
        assert!(
            has_message(
                &warnings,
                "declare overlapping scope: /w/a/src ⊃ /w/a/src/lib.rs"
            ),
            "{warnings:?}"
        );
        b.marker.scope = vec!["/w/a/src/lib.rs".to_string()];
        let warnings = overlap_warnings(&[a, b]);
        // One place, two spellings: named once, resolved (W-8).
        assert!(
            has_message(&warnings, "declare overlapping scope: /w/a/src/lib.rs"),
            "{warnings:?}"
        );
    }

    /// A folder a session's declared scope names, by any path at, inside or
    /// around it, is held: a session scoped to a parent folder holds every
    /// worktree under it. A neighbour, and a name that only starts the same,
    /// is not. A relative scope path is taken from the session's folder.
    #[test]
    fn a_scope_holds_what_it_names_what_is_in_it_and_what_holds_it_never_a_neighbour() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        for dir in ["a/b/src", "a/bc", "a/c", "elsewhere"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let at = |path: &str| root.join(path);
        let held = |folder: &str, scope: &str| {
            let mut scoped = view("1-1", "pi", "main", Liveness::Active, None, &[scope]);
            scoped.marker.worktree = at(folder).display().to_string();
            let mut held = Held::default();
            held.note(&scoped);
            held
        };
        let absolute = |path: &str| at(path).display().to_string();
        // Inside, at, and around the worktree.
        assert!(held("elsewhere", &absolute("a/b/src")).holds(&at("a/b")));
        assert!(held("elsewhere", &absolute("a/b")).holds(&at("a/b")));
        assert!(held("elsewhere", &absolute("a")).holds(&at("a/b")));
        assert!(held("elsewhere", &absolute("")).holds(&at("a/b")));
        // A neighbour, and a name that only starts the same, either way.
        assert!(!held("elsewhere", &absolute("a/c")).holds(&at("a/b")));
        assert!(!held("elsewhere", &absolute("a/b")).holds(&at("a/bc")));
        assert!(!held("elsewhere", &absolute("a/bc")).holds(&at("a/b")));
        // Relative paths, from the session's own folder.
        assert!(held("a/c", "..").holds(&at("a/b")));
        assert!(held("a/c", "../b").holds(&at("a/b")));
        assert!(!held("a/c", "../bc").holds(&at("a/b")));
        assert!(!held("a/c", ".").holds(&at("a/b")));
        // The folder a session works in holds only itself and what is in
        // it: working in a parent folder names nothing under it.
        let mut unscoped = view("2-2", "pi", "main", Liveness::Active, None, &[]);
        unscoped.marker.worktree = at("a").display().to_string();
        let mut held = Held::default();
        held.note(&unscoped);
        assert!(held.holds(&at("a")));
        assert!(!held.holds(&at("a/b")));
    }

    #[test]
    fn empty_worktrees_are_not_grouped_as_shared() {
        // Old Layer 1 markers default `worktree` to ""; they must not be reported
        // as sharing a worktree just because both are blank.
        let mut a = view("1-1", "claude", "feat/x", Liveness::Active, Some("a"), &[]);
        let mut b = view("2-2", "codex", "feat/y", Liveness::Active, Some("b"), &[]);
        a.marker.worktree = String::new();
        b.marker.worktree = String::new();
        let warnings = overlap_warnings(&[a, b]);
        assert!(!has_message(&warnings, "share worktree"));
    }

    #[test]
    fn stale_but_open_session_is_flagged() {
        let views = [view(
            "1-1",
            "codex",
            "feat/x",
            Liveness::Stale,
            Some("a"),
            &[],
        )];
        let warnings = overlap_warnings(&views);
        assert!(has_message(&warnings, "has not been seen for 90 minutes"));
    }

    fn sample_report() -> SessionsReport {
        SessionsReport {
            sessions: vec![view(
                "1-1",
                "codex",
                "feat/x",
                Liveness::Active,
                Some("why"),
                &[],
            )],
            warnings: vec![Warning {
                severity: Severity::Warning,
                message: "two sessions share a worktree".to_string(),
            }],
            coverage: Coverage::available(MARKER_SCAN_SOURCE),
            finished_worktrees: Vec::new(),
            elsewhere: Vec::new(),
            by_work: false,
            held: Held::default(),
            finished_partial: false,
        }
    }

    /// T-5/X-2: the default document is byte-identical to today — the
    /// unversioned one every consumer dual-reads.
    #[test]
    fn the_default_sessions_document_is_byte_identical_to_today() {
        let report = sample_report();
        assert_eq!(
            report_json(&report, false).unwrap(),
            serde_json::to_string_pretty(&report).unwrap()
        );
        let document: serde_json::Value =
            serde_json::from_str(&report_json(&report, false).unwrap()).unwrap();
        assert!(document.get("schema").is_none(), "{document}");
    }

    /// T-5: the shadow document adds `schema: toimija-sessions.v1` and
    /// changes nothing else, so a dual-reading consumer (vessa, leon,
    /// ohjaa) sees the same fields — coverage.status, warnings[].message,
    /// sessions[], elsewhere.
    #[test]
    fn the_shadow_document_adds_only_the_schema_field() {
        let report = sample_report();
        let plain: serde_json::Value =
            serde_json::from_str(&report_json(&report, false).unwrap()).unwrap();
        let versioned: serde_json::Value =
            serde_json::from_str(&report_json(&report, true).unwrap()).unwrap();
        assert_eq!(versioned["schema"], SESSIONS_SCHEMA);
        let mut without_schema = versioned.clone();
        without_schema.as_object_mut().unwrap().remove("schema");
        assert_eq!(without_schema, plain, "only the schema field is added");
        // The fields the landed consumers read are all still there.
        assert_eq!(versioned["coverage"]["status"], "available");
        assert_eq!(
            versioned["warnings"][0]["message"],
            "two sessions share a worktree"
        );
        assert_eq!(versioned["sessions"][0]["id"], "1-1");
    }

    /// T-4: three-valued liveness is preserved in the D-03 state — an
    /// unknown probe is `unknown`, a stale heartbeat is `pending`, and
    /// neither is ever `absent`.
    #[test]
    fn the_d03_state_preserves_three_valued_liveness() {
        use crate::coverage::State;
        assert_eq!(
            d03_state(Liveness::Active, PidCheck::Alive),
            State::Readable
        );
        assert_eq!(d03_state(Liveness::Stale, PidCheck::Alive), State::Pending);
        assert_eq!(
            d03_state(Liveness::Active, PidCheck::Unknown),
            State::Unknown
        );
        assert_eq!(
            d03_state(Liveness::Stale, PidCheck::Unknown),
            State::Unknown
        );
        // Total, and never absent — a listed session exists.
        assert_eq!(d03_state(Liveness::Active, PidCheck::Dead), State::Unknown);
        assert_eq!(d03_state(Liveness::Stale, PidCheck::Dead), State::Pending);
        for liveness in [Liveness::Active, Liveness::Stale] {
            for pid_check in [PidCheck::Alive, PidCheck::Dead, PidCheck::Unknown] {
                assert_ne!(
                    d03_state(liveness, pid_check),
                    State::Absent,
                    "{liveness:?} {pid_check:?} is never absent"
                );
            }
        }
    }

    /// The incident shape of 2026-12-29 (W-8, ratified): a workspace folder
    /// that holds sibling repositories and an accidental empty `.git` — so the
    /// folder looks like a repository — and a session working in it that
    /// declares the catch-all `.`.
    fn incident_workspace() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let ws = canonical(temp.path()).join("ws");
        // The accidental empty git repo at the workspace root: a `.git`
        // directory with an unborn HEAD and no refs, as `git init` leaves it.
        fs::create_dir_all(ws.join(".git/refs/heads")).unwrap();
        fs::write(ws.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        // Sibling repositories, each a real-looking clone.
        for repo in ["habitat", "toimija"] {
            fs::create_dir_all(ws.join(repo).join(".git/refs/heads")).unwrap();
            fs::write(ws.join(repo).join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        fs::create_dir_all(ws.join("toimija/src")).unwrap();
        (temp, ws)
    }

    /// W-8: a catch-all `.` entry must not swallow sibling repositories. The
    /// accidental empty `.git` at the workspace root must not make the folder
    /// a legitimate catch-all target: the entry names nothing, holds no
    /// sibling, and produces no overlap warning — and the refusal is said,
    /// never silent.
    #[test]
    fn a_catch_all_scope_does_not_swallow_sibling_repositories() {
        let (_temp, ws) = incident_workspace();
        // The catch-all names nothing, however spelled.
        assert_eq!(resolve_scope(".", Some(&ws)), None);
        assert_eq!(resolve_scope("./", Some(&ws)), None);

        // A session in the workspace folder declaring `.` holds no sibling.
        let mut catchall = view(
            "9-9",
            "claude",
            "main",
            Liveness::Active,
            Some("sweep"),
            &["."],
        );
        catchall.marker.worktree = ws.display().to_string();
        let mut held = Held::default();
        held.note(&catchall);
        assert!(!held.holds(&ws.join("toimija")), "{held:?}");
        assert!(!held.holds(&ws.join("habitat")), "{held:?}");

        // No overlap warning from the pair — and the refused catch-all is
        // said in the warnings, never silent.
        let mut child = view(
            "1-1",
            "vibe",
            "feat/x",
            Liveness::Active,
            Some("fix"),
            &["src/sessions.rs"],
        );
        child.marker.worktree = ws.join("toimija").display().to_string();
        let warnings = overlap_warnings(&[catchall.clone(), child]);
        assert!(!has_message(&warnings, "overlapping scope"), "{warnings:?}");
        assert!(
            warnings
                .iter()
                .any(|w| w.message.contains("claude (9-9)") && w.message.contains("names nothing")),
            "{warnings:?}"
        );

        // The same session genuinely naming one sibling still names it, and
        // only it.
        let mut named = catchall.clone();
        named.marker.scope = vec![ws.join("habitat").display().to_string()];
        let mut held = Held::default();
        held.note(&named);
        assert!(held.holds(&ws.join("habitat")), "{held:?}");
        assert!(!held.holds(&ws.join("toimija")), "{held:?}");
    }

    /// W-8 at the listing level: a session outside any repository whose only
    /// scope entry is a refused catch-all names no repository; the workspace
    /// folder's own listing still sees the session (it works there) and says
    /// the catch-all names nothing; a genuine entry still names its repository.
    #[test]
    fn a_refused_catch_all_names_no_repository_in_the_listing() {
        let (_temp, ws) = incident_workspace();
        let mut catchall = view(
            "9-9",
            "claude",
            "main",
            Liveness::Active,
            Some("sweep"),
            &["."],
        );
        catchall.marker.worktree = ws.display().to_string();
        let outside = |view: SessionView| {
            Outside::Read(Box::new(SessionsReport {
                sessions: vec![view],
                warnings: Vec::new(),
                coverage: Coverage::available("test"),
                finished_worktrees: Vec::new(),
                elsewhere: Vec::new(),
                by_work: false,
                held: Held::default(),
                finished_partial: false,
            }))
        };
        // Asked from a sibling repository: the catch-all names nothing there.
        let report = clone_report(
            &crate::command::ProcessCommandRunner,
            &ws.join("toimija"),
            Some(&ws.join("toimija/.git")),
            &outside(catchall.clone()),
        )
        .unwrap();
        assert!(
            report
                .elsewhere
                .iter()
                .all(|other| other.view.marker.id != "9-9"),
            "{report:?}"
        );
        // Asked from the workspace folder itself — which the accidental empty
        // `.git` makes look like a repository — the session is seen (its
        // folder is that folder), and its refused catch-all is said.
        let report = clone_report(
            &crate::command::ProcessCommandRunner,
            &ws,
            Some(&ws.join(".git")),
            &outside(catchall.clone()),
        )
        .unwrap();
        assert!(
            report
                .elsewhere
                .iter()
                .any(|other| other.view.marker.id == "9-9"),
            "{report:?}"
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.message.contains("names nothing")),
            "{report:?}"
        );
        // A genuine scope entry still names its repository.
        let mut named = catchall.clone();
        named.marker.scope = vec![ws.join("habitat").display().to_string()];
        let report = clone_report(
            &crate::command::ProcessCommandRunner,
            &ws.join("habitat"),
            Some(&ws.join("habitat/.git")),
            &outside(named),
        )
        .unwrap();
        assert!(
            report
                .elsewhere
                .iter()
                .any(|other| other.view.marker.id == "9-9" && other.found == Found::Scope),
            "{report:?}"
        );
    }

    /// W-8: a catch-all within the one repository the session works in still
    /// names it — at the root, in a subfolder, and one level up — and two
    /// sessions in that repository still overlap, with the warning naming the
    /// actual places.
    #[test]
    fn a_catch_all_within_one_repository_still_names_it() {
        let temp = tempfile::tempdir().unwrap();
        let repo = canonical(temp.path()).join("repo");
        fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let sub = repo.join("src");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(resolve_scope(".", Some(&repo)), Some(repo.clone()));
        assert_eq!(resolve_scope(".", Some(&sub)), Some(sub.clone()));
        assert_eq!(resolve_scope("..", Some(&sub)), Some(repo.clone()));

        let mut a = view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("a"),
            &["."],
        );
        a.marker.worktree = repo.display().to_string();
        let mut b = view(
            "2-2",
            "codex",
            "feat/y",
            Liveness::Active,
            Some("b"),
            &["src/lib.rs"],
        );
        b.marker.worktree = repo.display().to_string();
        let warnings = overlap_warnings(&[a, b]);
        let expected = format!(
            "{} ⊃ {}",
            crate::path_codec::display(&repo),
            crate::path_codec::display(&repo.join("src/lib.rs"))
        );
        assert!(has_message(&warnings, &expected), "{warnings:?}");
    }

    /// W-8: a catch-all may not reach above the repository the session works
    /// in; the refusal is said, never silent.
    #[test]
    fn a_catch_all_may_not_reach_above_the_declaring_repository() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        let repo = root.join("group/repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let deep = repo.join("src/deep");
        fs::create_dir_all(&deep).unwrap();
        // Within the repository: allowed.
        assert_eq!(resolve_scope("..", Some(&deep)), Some(repo.join("src")));
        assert_eq!(resolve_scope("../..", Some(&deep)), Some(repo.clone()));
        // Above it: refused — four levels up lands on the temp root, whose
        // only child holds no `.git`, so it is the reach above the repository
        // that refuses this one.
        assert_eq!(resolve_scope("../../../..", Some(&deep)), None);
        // Three levels up lands on `group`, which directly holds the
        // repository: refused too.
        assert_eq!(resolve_scope("../../..", Some(&deep)), None);

        let mut v = view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("a"),
            &["../../../.."],
        );
        v.marker.worktree = deep.display().to_string();
        let warnings = overlap_warnings(&[v]);
        assert!(
            warnings.iter().any(|w| w.message.contains("names nothing")
                && w.message.contains("above the repository")),
            "{warnings:?}"
        );
    }

    /// W-8, fail-closed: a catch-all whose folder cannot be read names
    /// nothing and is said — never silently kept as written.
    #[test]
    fn an_unreadable_catch_all_folder_names_nothing_and_is_said() {
        let temp = tempfile::tempdir().unwrap();
        let gone = canonical(temp.path()).join("gone");
        assert_eq!(resolve_scope(".", Some(&gone)), None);
        let mut v = view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("a"),
            &["."],
        );
        v.marker.worktree = gone.display().to_string();
        let warnings = overlap_warnings(&[v]);
        assert!(
            warnings.iter().any(|w| w.message.contains("names nothing")),
            "{warnings:?}"
        );
    }

    /// Review round 1 (look): the scan is fail-closed per child, not only
    /// per folder — a child whose `.git` cannot be stated (a permission
    /// denial, say) refuses the catch-all rather than reading as "no
    /// repository here". A child that is a plain file cannot hold a `.git`
    /// and reads as absence. Skipped when running as root: mode bits do not
    /// deny root traversal, so the denial cannot be simulated there.
    #[cfg(unix)]
    #[test]
    fn an_uninspectable_child_refuses_the_catch_all_fail_closed() {
        use std::os::unix::fs::PermissionsExt;
        // Root (or CAP_DAC_OVERRIDE) traverses a mode-000 directory, so the
        // denial cannot be simulated there; the refusal path itself is
        // pinned by the unreadable-folder test above.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let ws = canonical(temp.path()).join("ws");
        let blocked = ws.join("blocked");
        let plain = ws.join("plain-file");
        fs::create_dir_all(&blocked).unwrap();
        fs::write(&plain, "not a directory").unwrap();
        // No search permission on the child: stating `blocked/.git` fails
        // with a permission error, which must refuse, never read as absence.
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        let result = resolve_scope(".", Some(&ws));
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result, None, "an uninspectable child refuses, fail-closed");
        // A plain file child cannot hold a `.git`: absence, and the
        // catch-all stands.
        fs::remove_dir_all(&blocked).unwrap();
        assert_eq!(resolve_scope(".", Some(&ws)), Some(ws.clone()));
    }

    /// W-8 (b): an overlap warning names the actual conflicting places — the
    /// resolved paths — not the spellings each session declared.
    #[test]
    fn an_overlap_warning_names_the_actual_conflicting_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        let a_dir = root.join("a");
        let b_dir = root.join("b");
        fs::create_dir_all(a_dir.join("src")).unwrap();
        fs::create_dir_all(&b_dir).unwrap();
        // One place, spelled relatively by one session and absolutely by the
        // other: the warning names the place once, resolved.
        let mut a = view(
            "1-1",
            "claude",
            "feat/x",
            Liveness::Active,
            Some("a"),
            &["src/lib.rs"],
        );
        a.marker.worktree = a_dir.display().to_string();
        let mut b = view(
            "2-2",
            "codex",
            "feat/y",
            Liveness::Active,
            Some("b"),
            &[&a_dir.join("src/lib.rs").display().to_string()],
        );
        b.marker.worktree = b_dir.display().to_string();
        let warnings = overlap_warnings(&[a, b]);
        let place = crate::path_codec::display(&a_dir.join("src/lib.rs"));
        assert!(
            warnings.iter().any(|w| w
                .message
                .contains(&format!("declare overlapping scope: {place}"))),
            "{warnings:?}"
        );
        // No declared spelling leaks into the message: not "src/lib.rs"
        // alone, and no "=" of two spellings.
        assert!(
            !warnings.iter().any(|w| w.message.contains(" = ")),
            "{warnings:?}"
        );
    }
}
