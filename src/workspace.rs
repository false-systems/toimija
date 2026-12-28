//! A workspace: a folder that holds repositories and says so with
//! `.toimija/workspace.yaml`.
//!
//! Outside any Git repository, the nearest such file above the current
//! directory names the workspace. Its packet is built by reading files only:
//! the workspace file, each repository's `HEAD`, `.toimija/repo.yaml`, the
//! session markers of each of its worktrees, the handovers its common git dir
//! keeps per work, and bounded root dependency manifests and
//! lockfiles. Build definitions are never executed. A repository with no
//! work costs no git process; one with a work starts a single
//! `git for-each-ref`, and a config read, one `git cat-file` plus one
//! `git rev-list` when a handover's branch was deleted, so its notes on branches the default branch already contains are
//! told apart from open work. What a file cannot tell
//! (uncommitted work, validation) is not in the packet; `toimija enter`
//! inside a repository has it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::command::CommandRunner;
use crate::config::RepoConfig;
use crate::sessions::{self, Found, Liveness, SessionView};
use crate::work::{self, Work};

mod relationships;
pub use relationships::Contract;
use relationships::{DeclaredRelationship, Relationship};

/// The file that makes a folder a workspace, relative to the folder.
pub const WORKSPACE_PATH: &str = ".toimija/workspace.yaml";

/// The schema of the JSON workspace packet.
pub const SCHEMA: &str = "toimija-workspace.v1";

/// One line saying what the packet leaves out and where it is.
pub const NOT_INCLUDED: &str = "Uncommitted work and validation are per repository: \
run `toimija enter` inside a repository for them.";

/// `.toimija/workspace.yaml`. Every field is optional, and an empty file is
/// a workspace. A field this version does not know is refused by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceFile {
    pub role: Option<String>,
    pub read_first: Vec<PathBuf>,
    pub projects: Vec<DeclaredProject>,
    pub relationships: Vec<DeclaredRelationship>,
}

/// A named group of the folder's repositories and what it is. A repository
/// may be in several.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredProject {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub repositories: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub role: Option<String>,
    pub repositories: Vec<String>,
}

/// The declared projects, as written. One with a blank name is a gap; a
/// repository it names that `present` does not know is a gap too, and stays
/// listed: the declaration is the person's, and what is missing is said.
fn projects(
    declared: &[DeclaredProject],
    present: impl Fn(&str) -> bool,
    not_read: &mut Vec<NotRead>,
) -> Vec<Project> {
    let mut found = Vec::new();
    for project in declared {
        if project.name.trim().is_empty() {
            not_read.push(NotRead {
                what: WORKSPACE_PATH.to_string(),
                reason: "a project must have a nonblank name".to_string(),
            });
            continue;
        }
        for repository in &project.repositories {
            if !present(repository) {
                not_read.push(NotRead {
                    what: WORKSPACE_PATH.to_string(),
                    reason: format!(
                        "project {:?} names repository {repository:?}, which is not present",
                        project.name
                    ),
                });
            }
        }
        found.push(Project {
            name: project.name.clone(),
            role: project.role.clone().filter(|role| !role.trim().is_empty()),
            repositories: project.repositories.clone(),
        });
    }
    found
}

/// Whether `folder` holds a workspace file entry. Presence is checked without
/// following symlinks ([`fs::symlink_metadata`]): a linked or otherwise
/// non-regular `.toimija/workspace.yaml` — including a dangling link — still
/// makes the folder a workspace, and the bounded no-follow read then reports
/// it as an explicit gap. A dangling link is never mistaken for no workspace
/// at all (WP-04 review finding; `is_file()` follows links and misses one).
pub(crate) fn has_workspace_file(folder: &Path) -> bool {
    fs::symlink_metadata(folder.join(WORKSPACE_PATH)).is_ok()
}

/// The nearest folder at or above `cwd` that holds a workspace file. The
/// walk starts from the current directory, canonicalized, so a symlinked
/// path and its target find the same workspace.
pub fn find(cwd: &Path) -> Option<PathBuf> {
    let start = cwd.canonicalize().ok()?;
    start
        .ancestors()
        .find(|folder| has_workspace_file(folder))
        .map(Path::to_path_buf)
}

/// Read and parse the workspace file of `root`.
pub fn load(root: &Path) -> Result<WorkspaceFile> {
    parse(&read(root)?, root)
}

/// The workspace file of `root`, read bounded and no-follow
/// ([`crate::bounded`]): a symlink is refused, never followed out of the
/// folder, and no read is unbounded. The error names the file and why it was
/// not read.
fn read(root: &Path) -> Result<String> {
    let path = root.join(WORKSPACE_PATH);
    crate::bounded::read(&path)
        .with_context(|| format!("failed to read workspace file at {}", path.display()))
}

fn parse(text: &str, root: &Path) -> Result<WorkspaceFile> {
    let path = root.join(WORKSPACE_PATH);
    // An empty file, or one of comments only, is YAML's null: a workspace
    // with nothing declared.
    let file: Option<WorkspaceFile> = serde_yaml::from_str(text)
        .with_context(|| format!("invalid workspace file at {}", path.display()))?;
    Ok(file.unwrap_or_default())
}

/// The workspace packet. Paths are strings as a person reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspacePacket {
    pub schema: &'static str,
    pub workspace: WorkspaceBlock,
    /// The named groups of repositories the workspace file declares.
    pub projects: Vec<Project>,
    /// The repositories directly inside the folder: those with an open
    /// session or a work with a handover first, then by name.
    pub repositories: Vec<Repository>,
    /// Sessions open in the workspace folder itself, outside any repository.
    pub sessions: Vec<OpenSession>,
    pub relationships: Vec<Relationship>,
    pub relationship_coverage: &'static str,
    /// What could not be read, each with its reason. Never dropped silently.
    pub not_read: Vec<NotRead>,
    pub not_included: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceBlock {
    pub folder: String,
    pub role: Option<String>,
    pub read_first: Vec<ReadFirst>,
    /// Whether `role` is unknown because the workspace file could not be
    /// read, as opposed to not set. Rendered, not serialized twice; the JSON
    /// shape is unchanged (`role` is `null` and `not_read` names the file).
    #[serde(skip)]
    role_unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFirst {
    pub path: String,
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repository {
    pub name: String,
    /// From the repository's own `.toimija/repo.yaml`. `None` when it has
    /// none, names no role, or cannot be read (then `not_read` says why).
    pub role: Option<String>,
    /// The branch `HEAD` names, or `detached at <short id>`. `None` when
    /// `HEAD` cannot be read: unknown, never a guess.
    pub branch: Option<String>,
    /// The open sessions of every worktree of the repository, and those
    /// opened outside any repository whose declared scope names it.
    pub sessions: Vec<OpenSession>,
    /// The handover of the work (branch) its own folder has checked out:
    /// its main working copy, or the linked worktree the entry is.
    pub handover: Option<WaitingHandover>,
    /// Its works: open work first, then notes on branches already in the
    /// default branch, each newest first, at most [`work::SHOWN`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub works: Vec<Work>,
    /// How many more works not known to be in base than `works` shows there
    /// are; a work whose state could not be read is counted here.
    #[serde(skip_serializing_if = "is_zero")]
    pub more_works: usize,
    /// How many more notes on branches already in the default branch there
    /// are than `works` shows.
    #[serde(skip_serializing_if = "is_zero")]
    pub more_in_base: usize,
    /// Whether `role` is unknown because its file could not be read, as
    /// opposed to not set. Rendered, not serialized twice.
    #[serde(skip)]
    role_unreadable: bool,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenSession {
    pub id: String,
    pub agent: String,
    /// `live` or `stale`.
    pub liveness: &'static str,
    pub intent: Option<String>,
    pub scope: Vec<String>,
    /// The work: the branch its worktree has checked out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
    /// For a session of a repository not in its main working copy: `worktree`
    /// (another worktree of the repository) or `scope` (opened outside any
    /// repository, naming it in scope).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
    /// Unix seconds its `run` last stamped its marker.
    #[serde(skip)]
    pub seen_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingHandover {
    pub written_at: u64,
    pub first_line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotRead {
    pub what: String,
    pub reason: String,
}

/// Build the packet for the workspace at `root`. `runner` is used only to
/// ask whether a session's process is alive; nothing here starts git.
pub fn build(runner: &dyn CommandRunner, root: &Path) -> Result<WorkspacePacket> {
    let mut not_read = Vec::new();
    // A workspace file that cannot be read — a link refused, a file over the
    // size bound, an unreadable file — is an explicit gap, never a silent
    // default: the packet is still printed from what can be read, the file is
    // named under Not read with its reason, and the role shows as unknown.
    // One that reads but does not parse stays an error, as documented.
    let (file, role_unreadable) = match read(root) {
        Ok(text) => (parse(&text, root)?, false),
        Err(error) => {
            not_read.push(NotRead {
                what: WORKSPACE_PATH.to_string(),
                reason: format!("{error:#}"),
            });
            (WorkspaceFile::default(), true)
        }
    };

    let read_first = file
        .read_first
        .iter()
        .map(|path| ReadFirst {
            path: crate::path_codec::display(path),
            missing: !root.join(path).exists(),
        })
        .collect();

    let mut repositories = Vec::new();
    let mut entries: Vec<PathBuf> = match fs::read_dir(root) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry.path()),
                Err(error) => {
                    not_read.push(NotRead {
                        what: "a folder entry".to_string(),
                        reason: error.to_string(),
                    });
                    None
                }
            })
            .collect(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", root.display()));
        }
    };
    entries.sort();
    // The sessions outside any repository, read once: the folder's own, and
    // those that name a repository in scope.
    let outside = sessions::outside(runner);
    for dir in &entries {
        if fs::symlink_metadata(dir.join(".git")).is_err() {
            continue;
        }
        repositories.push(repository(runner, dir, &outside, &mut not_read));
    }
    repositories.sort_by(|a, b| {
        let quiet =
            |repository: &Repository| repository.sessions.is_empty() && repository.works.is_empty();
        quiet(a).cmp(&quiet(b)).then_with(|| a.name.cmp(&b.name))
    });

    let sessions = folder_sessions(&outside, root, &mut not_read);
    let relationships = relationships::collect(root, &entries, &file.relationships, &mut not_read);
    let listed: BTreeSet<&str> = repositories
        .iter()
        .map(|repository| repository.name.as_str())
        .collect();
    let projects = projects(&file.projects, |name| listed.contains(name), &mut not_read);

    Ok(WorkspacePacket {
        schema: SCHEMA,
        workspace: WorkspaceBlock {
            folder: crate::path_codec::display(root),
            role: file.role.filter(|role| !role.trim().is_empty()),
            read_first,
            role_unreadable,
        },
        projects,
        repositories,
        sessions,
        relationships,
        relationship_coverage: relationships::COVERAGE,
        not_read,
        not_included: NOT_INCLUDED,
    })
}

fn repository(
    runner: &dyn CommandRunner,
    dir: &Path,
    outside: &sessions::Outside,
    not_read: &mut Vec<NotRead>,
) -> Repository {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut note = |what: &str, reason: String| {
        not_read.push(NotRead {
            what: format!("{name}: {what}"),
            reason,
        });
    };

    let (role, role_unreadable) = match RepoConfig::load_optional(dir) {
        Ok(config) => (
            config
                .map(|config| config.repo.role)
                .filter(|role| !role.trim().is_empty()),
            false,
        ),
        Err(error) => {
            note("role", error.to_string());
            (None, true)
        }
    };

    let branch = match branch(dir) {
        Ok(branch) => Some(branch),
        Err(reason) => {
            note("branch", reason);
            None
        }
    };

    // The clone's common git dir names its worktrees and keeps its handovers.
    let common = work::git_dir_of(dir).map(|git_dir| work::common_dir_of(&git_dir));
    let report = match sessions::clone_report(runner, dir, common.as_deref(), outside) {
        Ok(report) => {
            if let Some(reason) = report.coverage.reason.as_deref() {
                note("sessions", reason.to_string());
            }
            Some(report)
        }
        Err(error) => {
            note("sessions", format!("{error:#}"));
            None
        }
    };
    let sessions = report
        .iter()
        .flat_map(|report| {
            report
                .sessions
                .iter()
                .map(|view| open_session(view, None))
                .chain(
                    report
                        .elsewhere
                        .iter()
                        .map(|other| open_session(&other.view, Some(other.found))),
                )
        })
        .collect();

    let (works, more_works, more_in_base, handover) = match (&common, &report) {
        (Some(common), Some(report)) => {
            let (handovers, unreadable) = work::handovers(common);
            for reason in unreadable {
                note("handover", reason);
            }
            // Only a repository with work pays the one git process that says
            // which branches its default branch already contains.
            let has_sessions = !report.sessions.is_empty()
                || report
                    .elsewhere
                    .iter()
                    .any(|other| other.found == Found::Worktree);
            let base = if handovers.is_empty() && !has_sessions {
                None
            } else {
                // WP-08B TOI-003: a failed lookup is said with its kind, not
                // read as no default branch.
                let mut base_lookup_failed: Option<String> = None;
                let mut base_gaps: Vec<String> = Vec::new();
                let base = work::default_branch(common, &mut base_gaps).or_else(|| {
                    match crate::git::default_branch_full(runner, dir) {
                        Ok(Some((name, full))) => Some(work::DefaultBranch { name, full }),
                        Ok(None) => None,
                        Err(reason) => {
                            base_lookup_failed = Some(reason);
                            None
                        }
                    }
                });
                for reason in base_gaps {
                    note("in-base work", reason);
                }
                if let Some(reason) = base_lookup_failed {
                    note(
                        "in-base work",
                        format!("the default branch could not be determined: {reason}"),
                    );
                } else if base.is_none() {
                    note(
                        "in-base work",
                        "no default branch (origin/HEAD, origin/main, origin/master, \
                         main, master)"
                            .to_string(),
                    );
                }
                base
            };
            let in_base = base
                .as_ref()
                .map(|base| work::base_report(runner, dir, common, base, &handovers))
                .unwrap_or_default();
            for reason in in_base.gaps() {
                note("in-base work", reason.clone());
            }
            let (works, more_works, more_in_base) =
                work::of_clone(report, common, &handovers, &in_base);
            let handover = work::git_dir_of(dir)
                .and_then(|git_dir| work::branch_at(&git_dir))
                .and_then(|branch| work::read_handover(common, &branch))
                .map(|handover| WaitingHandover {
                    written_at: handover.written_at,
                    first_line: handover.first_line(),
                });
            (works, more_works, more_in_base, handover)
        }
        (None, _) => {
            note(
                "handovers",
                "the common git dir could not be found".to_string(),
            );
            (Vec::new(), 0, 0, None)
        }
        (_, None) => (Vec::new(), 0, 0, None),
    };

    Repository {
        name,
        role,
        branch,
        sessions,
        handover,
        works,
        more_works,
        more_in_base,
        role_unreadable,
    }
}

/// The branch a repository's `HEAD` file names, read without git. For a
/// `.git` file (a linked worktree or a submodule), `gitdir:` leads to the
/// directory whose `HEAD` it is.
fn branch(dir: &Path) -> std::result::Result<String, String> {
    let dot_git = dir.join(".git");
    let metadata =
        fs::metadata(&dot_git).map_err(|error| format!(".git cannot be read: {error}"))?;
    let git_dir = if metadata.is_dir() {
        dot_git
    } else {
        let text = fs::read_to_string(&dot_git)
            .map_err(|error| format!(".git cannot be read: {error}"))?;
        let target = text
            .lines()
            .find_map(|line| line.strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| ".git is a file with no `gitdir:` line".to_string())?;
        dir.join(target)
    };
    let head = fs::read_to_string(git_dir.join("HEAD"))
        .map_err(|error| format!("HEAD cannot be read: {error}"))?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        if name.is_empty() {
            return Err("HEAD names no ref".to_string());
        }
        return Ok(name.to_string());
    }
    let is_object_id = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
    if is_object_id {
        return Ok(format!("detached at {}", &head[..7]));
    }
    Err("HEAD is neither a ref nor a commit id".to_string())
}

/// A listed session: live or stale.
fn open_session(view: &SessionView, found: Option<Found>) -> OpenSession {
    OpenSession {
        id: view.marker.id.clone(),
        agent: view.agent_label().to_string(),
        liveness: match view.liveness {
            Liveness::Active => "live",
            Liveness::Stale => "stale",
        },
        intent: view.marker.intent.clone(),
        scope: view.marker.scope.clone(),
        work: view.work.clone(),
        found,
        seen_at: view.marker.last_seen_at.unwrap_or(view.marker.started_at),
    }
}

/// Sessions `run` opened outside any repository whose folder is this
/// workspace or below it, and not inside a repository.
fn folder_sessions(
    outside: &sessions::Outside,
    root: &Path,
    not_read: &mut Vec<NotRead>,
) -> Vec<OpenSession> {
    let report = match outside {
        sessions::Outside::Read(report) => report,
        sessions::Outside::NotRead(reason) => {
            not_read.push(NotRead {
                what: "sessions in this folder".to_string(),
                reason: reason.clone(),
            });
            return Vec::new();
        }
        sessions::Outside::Skipped => return Vec::new(),
    };
    if let Some(reason) = report.coverage.reason.as_deref() {
        not_read.push(NotRead {
            what: "sessions in this folder".to_string(),
            reason: reason.to_string(),
        });
    }
    report
        .sessions
        .iter()
        .filter(|view| in_workspace_outside_repositories(Path::new(&view.marker.worktree), root))
        .map(|view| open_session(view, None))
        .collect()
}

/// Whether `folder` is `root` or below it, with no repository between the
/// two. Both sides are canonicalized before the comparison.
fn in_workspace_outside_repositories(folder: &Path, root: &Path) -> bool {
    let (Ok(folder), Ok(root)) = (folder.canonicalize(), root.canonicalize()) else {
        return false;
    };
    if !folder.starts_with(&root) {
        return false;
    }
    folder
        .ancestors()
        .take_while(|ancestor| *ancestor != root)
        .all(|ancestor| fs::symlink_metadata(ancestor.join(".git")).is_err())
}

/// The packet as Markdown.
pub fn render_markdown(packet: &WorkspacePacket) -> String {
    let mut out = String::new();
    let or = |value: &Option<String>, missing: &str| value.clone().unwrap_or(missing.to_string());
    writeln!(out, "# Toimija Workspace").unwrap();
    writeln!(out, "\n## Workspace").unwrap();
    writeln!(out, "- folder: {}", packet.workspace.folder).unwrap();
    // A role whose file could not be read shows as unknown, never as a
    // silent default; the Not read section names the file and its reason.
    let workspace_role = if packet.workspace.role_unreadable {
        "unknown".to_string()
    } else {
        or(&packet.workspace.role, "not set")
    };
    writeln!(out, "- role: {}", text(&workspace_role)).unwrap();

    writeln!(out, "\n## Read first").unwrap();
    if packet.workspace.read_first.is_empty() {
        writeln!(out, "- none").unwrap();
    }
    for entry in &packet.workspace.read_first {
        let missing = if entry.missing { " (missing)" } else { "" };
        writeln!(out, "- {}{missing}", entry.path).unwrap();
    }

    if !packet.projects.is_empty() {
        writeln!(out, "\n## Projects").unwrap();
    }
    for project in &packet.projects {
        writeln!(out, "{}", project_line("- ", project)).unwrap();
        if !project.repositories.is_empty() {
            let names: Vec<_> = project.repositories.iter().map(|name| text(name)).collect();
            writeln!(out, "  - repositories: {}", names.join(", ")).unwrap();
        }
    }

    writeln!(out, "\n## Repositories").unwrap();
    if packet.repositories.is_empty() {
        writeln!(out, "- none").unwrap();
    }
    for repository in &packet.repositories {
        writeln!(out, "- {}", text(&repository.name)).unwrap();
        let no_role = if repository.role_unreadable {
            "unknown"
        } else {
            "not set"
        };
        writeln!(out, "  - role: {}", brief(&or(&repository.role, no_role))).unwrap();
        writeln!(
            out,
            "  - branch: {}",
            text(&or(&repository.branch, "unknown"))
        )
        .unwrap();
        let named: Vec<&OpenSession> = repository
            .sessions
            .iter()
            .filter(|session| session.found == Some(Found::Scope))
            .collect();
        if repository.works.is_empty() && named.is_empty() {
            writeln!(out, "  - works: none").unwrap();
        }
        work::render_works(
            &mut out,
            &repository.works,
            repository.more_works,
            repository.more_in_base,
            "  ",
        );
        for session in named {
            writeln!(
                out,
                "  - named in scope from outside any repository: {} ({}), seen {}: {}",
                text(&session.agent),
                session.liveness,
                work::utc_minute(session.seen_at),
                brief(session.intent.as_deref().unwrap_or("unknown"))
            )
            .unwrap();
        }
    }

    writeln!(out, "\n## Repository relationships").unwrap();
    let escaped = |text: &str| crate::path_codec::display(Path::new(text));
    for relation in &packet.relationships {
        writeln!(
            out,
            "- {} → {}: {} [{}; {}]",
            escaped(&relation.from),
            escaped(&relation.to),
            escaped(&relation.kind),
            relation.basis,
            escaped(&relation.source)
        )
        .unwrap();
        render_contract(&mut out, &relation.contract);
    }
    if packet.relationships.is_empty() {
        writeln!(out, "- none found (not proof of independence)").unwrap();
    }
    writeln!(out, "{}", packet.relationship_coverage).unwrap();

    writeln!(out, "\n## Sessions in this folder").unwrap();
    if packet.sessions.is_empty() {
        writeln!(out, "- none").unwrap();
    }
    for session in &packet.sessions {
        writeln!(out, "- {}", session_line(session)).unwrap();
        render_scope(&mut out, session, "  ");
    }

    if !packet.not_read.is_empty() {
        writeln!(out, "\n## Not read").unwrap();
        for item in &packet.not_read {
            writeln!(out, "- {}: {}", escaped(&item.what), escaped(&item.reason)).unwrap();
        }
    }

    writeln!(out, "\n## Not in this packet").unwrap();
    writeln!(out, "{}", packet.not_included).unwrap();
    out
}

/// Text a person or an agent wrote, made safe to sit on one packet line:
/// control characters stay visible as escapes, nothing is silently dropped.
fn text(value: &str) -> String {
    crate::path_codec::escape_text(value)
}

fn project_line(prefix: &str, project: &Project) -> String {
    match &project.role {
        Some(role) => format!("{prefix}{}: {}", text(&project.name), text(role)),
        None => format!("{prefix}{}: role not set", text(&project.name)),
    }
}

fn render_contract(out: &mut String, contract: &[Contract]) {
    for file in contract {
        let missing = if file.missing { " (missing)" } else { "" };
        writeln!(out, "  - contract: {}{missing}", text(&file.path)).unwrap();
    }
}

/// What the workspace above a repository says about that repository: the
/// projects it is in, the declared relationships that touch it, and what its
/// neighbours are. Read from files; no git process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub folder: String,
    pub role: Option<String>,
    pub read_first: Vec<ReadFirst>,
    pub projects: Vec<Project>,
    pub relationships: Vec<MemberRelationship>,
    pub neighbours: Vec<Neighbour>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_read: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRelationship {
    pub from: String,
    pub to: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contract: Vec<Contract>,
}

/// A repository at the other end of a relationship, and what it says it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Neighbour {
    pub name: String,
    pub role: Option<String>,
}

/// The membership of the repository whose main working copy is `main_root`,
/// when a workspace file sits in the folder directly above it and has
/// something to say. Only declared relationships are read: inferring the
/// others means reading every repository's manifests, which the workspace
/// packet does and a repository's packet does not.
pub fn membership(main_root: &Path) -> Option<Membership> {
    let main_root = main_root.canonicalize().ok()?;
    let name = main_root.file_name()?.to_str()?.to_owned();
    let root = main_root.parent()?;
    if !has_workspace_file(root) {
        return None;
    }
    let folder = crate::path_codec::display(root);
    let file = match load(root) {
        Ok(file) => file,
        Err(error) => {
            return Some(Membership {
                folder,
                not_read: vec![format!("{error:#}")],
                ..Membership::default()
            });
        }
    };
    let mut not_read = Vec::new();
    let projects: Vec<Project> = file
        .projects
        .iter()
        .filter(|project| !project.name.trim().is_empty())
        .filter(|project| project.repositories.contains(&name))
        .map(|project| Project {
            name: project.name.clone(),
            role: project.role.clone().filter(|role| !role.trim().is_empty()),
            repositories: project
                .repositories
                .iter()
                .filter(|other| **other != name)
                .cloned()
                .collect(),
        })
        .collect();
    let relationships: Vec<MemberRelationship> = file
        .relationships
        .iter()
        .filter(|relation| relation.from == name || relation.to == name)
        .filter(|relation| !relation.kind.trim().is_empty())
        .map(|relation| MemberRelationship {
            from: relation.from.clone(),
            to: relation.to.clone(),
            kind: relation.kind.clone(),
            contract: relationships::contract(root, &relation.contract),
        })
        .collect();
    let others: BTreeSet<&str> = relationships
        .iter()
        .flat_map(|relation| [relation.from.as_str(), relation.to.as_str()])
        .filter(|other| *other != name)
        .collect();
    let neighbours = others
        .into_iter()
        .map(|other| {
            let role = match RepoConfig::load_optional(&root.join(other)) {
                Ok(config) => config
                    .map(|config| config.repo.role)
                    .filter(|role| !role.trim().is_empty()),
                Err(error) => {
                    not_read.push(format!("{other}: role: {error}"));
                    None
                }
            };
            Neighbour {
                name: other.to_owned(),
                role,
            }
        })
        .collect();
    let role = file.role.filter(|role| !role.trim().is_empty());
    if role.is_none() && projects.is_empty() && relationships.is_empty() {
        return None;
    }
    let read_first = file
        .read_first
        .iter()
        .map(|path| ReadFirst {
            path: crate::path_codec::display(&root.join(path)),
            missing: !root.join(path).exists(),
        })
        .collect();
    Some(Membership {
        folder,
        role,
        read_first,
        projects,
        relationships,
        neighbours,
        not_read,
    })
}

/// The "Project context" section of a repository's packet.
pub fn render_membership(out: &mut String, membership: &Membership) {
    writeln!(out, "\n## Project context").unwrap();
    for reason in &membership.not_read {
        writeln!(out, "- not read: {}", text(reason)).unwrap();
    }
    if let Some(role) = &membership.role {
        writeln!(out, "- workspace: {}", text(role)).unwrap();
    }
    for project in &membership.projects {
        writeln!(out, "{}", project_line("- part of ", project)).unwrap();
        if !project.repositories.is_empty() {
            let names: Vec<_> = project.repositories.iter().map(|name| text(name)).collect();
            writeln!(out, "  - with: {}", names.join(", ")).unwrap();
        }
    }
    for relation in &membership.relationships {
        writeln!(
            out,
            "- {} → {}: {}",
            text(&relation.from),
            text(&relation.to),
            text(&relation.kind)
        )
        .unwrap();
        render_contract(out, &relation.contract);
    }
    for neighbour in &membership.neighbours {
        match &neighbour.role {
            // `brief` already escapes; wrapping it in `text` would double
            // the escapes.
            Some(role) => writeln!(out, "- {} is: {}", text(&neighbour.name), brief(role)),
            None => writeln!(out, "- {} is: role not set", text(&neighbour.name)),
        }
        .unwrap();
    }
    for entry in &membership.read_first {
        let missing = if entry.missing { " (missing)" } else { "" };
        writeln!(out, "- read first: {}{missing}", entry.path).unwrap();
    }
    if membership.not_read.is_empty() {
        writeln!(
            out,
            "- declared in {}/{WORKSPACE_PATH}; `toimija enter` in that folder shows every \
             repository and the inferred dependencies",
            membership.folder
        )
        .unwrap();
    }
}

fn render_scope(out: &mut String, session: &OpenSession, indent: &str) {
    if !session.scope.is_empty() {
        let paths: Vec<_> = session
            .scope
            .iter()
            .map(|path| crate::path_codec::display(Path::new(path)))
            .collect();
        writeln!(out, "{indent}scope: {}", paths.join(", ")).unwrap();
    }
}

/// The longest role, intent or handover line shown for one repository. The
/// JSON packet carries each whole.
const BRIEF_WIDTH: usize = 100;

/// One line of a repository's entry, short enough that a folder of many
/// repositories stays a packet an agent reads whole.
///
/// The whole text stays visible: newlines and other control characters are
/// escaped (`\n`, `\u{1b}`) rather than dropped, so a declared multiline
/// intent or role keeps its later lines instead of silently losing them or
/// forging new ones. Only the width is capped, and the cap is visible (a
/// trailing `…`); the JSON packet carries each whole.
pub(crate) fn brief(text: &str) -> String {
    let line = crate::path_codec::escape_text(text);
    match line.char_indices().nth(BRIEF_WIDTH) {
        Some((at, _)) => format!("{}…", &line[..escape_safe_cut(&line, at)]),
        None => line,
    }
}

/// Move a width cap back to the start of an escape sequence it would split,
/// so a truncated line never shows half of a `\u{1b}`. `at` is the byte index
/// of the first character past the cap; the escape notation is `escape_text`'s
/// (`\n`, `\\`, `\u{…}`).
fn escape_safe_cut(line: &str, at: usize) -> usize {
    let head = &line[..at];
    let Some(back) = head.rfind('\\') else {
        return at;
    };
    let rest = &head[back..];
    // A `\u{…}` escape is complete only when its closing brace is inside the
    // head; any other escape is two characters.
    let complete = if rest.starts_with("\\u") {
        rest.contains('}')
    } else {
        rest.chars().count() >= 2
    };
    if complete { at } else { back }
}

fn session_line(session: &OpenSession) -> String {
    format!(
        "{} ({}): {}",
        text(&session.agent),
        session.liveness,
        brief(session.intent.as_deref().unwrap_or("unknown"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn a_long_role_intent_or_handover_is_cut_to_one_short_line() {
        let long = "x".repeat(BRIEF_WIDTH + 40);
        let cut = brief(&long);
        assert_eq!(cut.chars().count(), BRIEF_WIDTH + 1);
        assert!(cut.ends_with('…'));
        // Multiline text keeps every line, visibly escaped — never silently
        // dropped to its first line (WP-04 T1, decision D-16).
        assert_eq!(brief("first line\nsecond line"), "first line\\nsecond line");
        assert_eq!(brief("short"), "short");
        assert_eq!(
            brief(&"é".repeat(BRIEF_WIDTH + 5)).chars().count(),
            BRIEF_WIDTH + 1
        );
    }

    /// WP-04 review finding: the width cap must not split an escape sequence.
    #[test]
    fn brief_never_splits_an_escape_sequence_at_the_cap() {
        // The escape straddles the cap: 98 plain characters, then `\u{1b}`
        // whose opening lands on the cap boundary.
        let text = format!("{}\u{1b}tail", "a".repeat(BRIEF_WIDTH - 2));
        let cut = brief(&text);
        assert!(cut.ends_with('…'), "{cut:?}");
        let body = cut.strip_suffix('…').unwrap();
        // No half-written escape: the body ends at a sequence boundary.
        assert!(!body.ends_with('\\') && !body.ends_with("\\u"), "{body:?}");
        assert!(
            !body.contains("\\u{") || body.contains("\\u{1b}"),
            "a split escape sequence: {body:?}"
        );
        // The cap backed off to the sequence start rather than splitting it.
        assert_eq!(body, "a".repeat(BRIEF_WIDTH - 2));
        // A cap that lands between whole escapes is unaffected.
        let plain = "x".repeat(BRIEF_WIDTH + 10);
        assert_eq!(brief(&plain), format!("{}…", "x".repeat(BRIEF_WIDTH)));
    }

    #[test]
    fn head_is_read_as_a_branch_a_detached_id_or_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write(root, "a/.git/HEAD", "ref: refs/heads/feat/login\n");
        assert_eq!(branch(&root.join("a")).unwrap(), "feat/login");

        let sha256 = "0123456789abcdef".repeat(4);
        write(root, "b/.git/HEAD", &format!("{sha256}\n"));
        assert_eq!(branch(&root.join("b")).unwrap(), "detached at 0123456");

        write(root, "c/.git/HEAD", "something else\n");
        assert!(branch(&root.join("c")).is_err());

        write(root, "d/.git", "not a pointer\n");
        assert!(branch(&root.join("d")).unwrap_err().contains("gitdir"));

        // An absolute `gitdir:` is followed as it stands.
        write(root, "store/HEAD", "ref: refs/heads/main\n");
        write(
            root,
            "e/.git",
            &format!("gitdir: {}\n", root.join("store").display()),
        );
        assert_eq!(branch(&root.join("e")).unwrap(), "main");
    }

    #[test]
    fn a_file_of_comments_or_nothing_is_an_empty_workspace() {
        let temp = tempfile::tempdir().unwrap();
        write(
            temp.path(),
            WORKSPACE_PATH,
            "# What this folder is for:\n# role: the services of one product\n",
        );
        assert_eq!(load(temp.path()).unwrap(), WorkspaceFile::default());
        write(temp.path(), WORKSPACE_PATH, "");
        assert_eq!(load(temp.path()).unwrap(), WorkspaceFile::default());
        write(temp.path(), WORKSPACE_PATH, "rolee: x\n");
        let error = format!("{:#}", load(temp.path()).unwrap_err());
        assert!(error.contains("rolee"), "{error}");
    }

    #[test]
    fn a_session_folder_counts_only_outside_repositories_and_inside_the_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("work");
        fs::create_dir_all(root.join("plain/deeper")).unwrap();
        write(&root, "repo/.git/HEAD", "ref: refs/heads/main\n");
        fs::create_dir_all(root.join("repo/src")).unwrap();
        fs::create_dir_all(temp.path().join("elsewhere")).unwrap();

        assert!(in_workspace_outside_repositories(&root, &root));
        assert!(in_workspace_outside_repositories(
            &root.join("plain/deeper"),
            &root
        ));
        assert!(!in_workspace_outside_repositories(
            &root.join("repo/src"),
            &root
        ));
        assert!(!in_workspace_outside_repositories(
            &temp.path().join("elsewhere"),
            &root
        ));
        assert!(!in_workspace_outside_repositories(
            &root.join("gone"),
            &root
        ));
    }
}
