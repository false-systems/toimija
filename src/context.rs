//! The packet: where the work stands, worked out from Git when it is asked
//! for and never written to disk, so it cannot go stale.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::adapters::LanguageAdapter;
use crate::command::CommandRunner;
use crate::config::RepoConfig;
use crate::git::{self, ChangedFile, GitState};
use crate::repo::{self, RepoInfo, RepoKind};
use crate::session::SessionMarker;
use crate::validate::ValidationPlan;

pub const CONTEXT_SCHEMA: &str = "toimija-context.v4";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContextPacket {
    pub schema: String,
    pub repo: RepoInfo,
    pub repo_kind: RepoKind,
    #[serde(default)]
    pub secondary_languages: Vec<repo::DetectedLanguage>,
    pub git: GitState,
    #[serde(with = "crate::path_codec::vec")]
    pub changed_surface: Vec<PathBuf>,
    pub changed_surface_source: ChangedSurfaceSource,
    pub read_first: Vec<ReadFirstEntry>,
    #[serde(with = "crate::path_codec::vec")]
    pub safe_to_ignore: Vec<PathBuf>,
    pub validation_plan: ValidationPlan,
    pub warnings: Vec<String>,
    /// A Git operation stopped part-way: a merge, rebase, cherry-pick, revert
    /// or bisect, as the files in the git dir say.
    pub git_operation: GitOperation,
    pub for_diff: bool,
    pub default_budget: Option<usize>,
    /// Under `toimija run`: the session's declared intent and scope, read
    /// from its marker when the packet is worked out. `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionBlock>,
    /// What the last agent on this work, the branch checked out here, left
    /// for the next one (`toimija handover`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<crate::work::Handover>,
    /// The branch checked out here has nothing its default branch lacks: no
    /// work is left on it. A note, not a landing verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_base: Option<crate::work::InBase>,
    /// In the main working copy: the repository's works (branches) with a
    /// handover or an open session in any of its worktrees: open work first,
    /// then notes already in base, each newest first, at most
    /// [`crate::work::SHOWN`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub works: Vec<crate::work::Work>,
    /// How many more works not known to be in base than `works` shows there
    /// are; a work whose state could not be read is counted here.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_works: usize,
    /// How many more notes on branches already in base than `works` shows.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_in_base: usize,
    /// The repository's other worktrees whose work is done here
    /// ([`crate::worktrees`]); `toimija sessions` says how to remove them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finished_worktrees: Vec<crate::worktrees::FinishedWorktree>,
    /// What the workspace above this repository says about it: its projects,
    /// the declared relationships that touch it and what its neighbours are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::workspace::Membership>,
    /// The open PR of the branch checked out here and where it stands
    /// (WP-13, toimija#333): composed from one bounded `gh pr list` read and
    /// one bounded `sykli status --pr` read, both through the bounded
    /// runner. Absent where there is nothing to ask about — no GitHub remote
    /// in the clone's config, a detached HEAD, no open PR for the branch —
    /// and `unknown` where a read could not answer, never a fabricated
    /// status. `work_out` leaves it `None`; the caller that renders the
    /// packet (`enter`) composes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<crate::pr::PrContext>,
}

/// The main working copy of the repository `git_dir` belongs to: the folder
/// that holds its common `.git` directory. A linked worktree's git dir names
/// the common one in its `commondir` file. Read from files; `None` for a
/// bare repository or a layout this cannot place.
fn main_working_copy(repo_root: &Path, git_dir: Option<&Path>) -> Option<PathBuf> {
    let git_dir = repo_root.join(git_dir?);
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()),
        Err(_) => git_dir,
    };
    let common = common.canonicalize().ok()?;
    (common.file_name()? == ".git").then(|| common.parent().map(Path::to_path_buf))?
}

/// The session a packet is worked out for: who it is and why that session
/// says it is here. `scope` is the agent's declaration, distinct from the
/// Git-derived `changed_surface`. Advisory, like the marker it mirrors.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionBlock {
    pub id: String,
    /// The name and role the session declared; absent when it declared none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub intent: Option<String>,
    pub scope: Vec<String>,
    /// Branch and HEAD when `run` started the session. They stay fixed so a
    /// later packet can report drift instead of overwriting the baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_head: Option<String>,
}

impl SessionBlock {
    pub fn of(marker: &SessionMarker) -> Self {
        Self {
            id: marker.id.clone(),
            name: marker.name.clone(),
            role: marker.role.clone(),
            intent: marker.intent.clone(),
            scope: marker.scope.clone(),
            entry_branch: marker.branch.clone(),
            entry_head: marker.head.clone(),
        }
    }
}

/// Where the changed surface came from. Named honestly: the surface either
/// reflects the whole branch (diff since the merge-base) or only the local
/// working tree and index, and we never claim branch-diff evidence we lack.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangedSurfaceSource {
    /// A merge-base exists, so the surface includes branch work since the base.
    BranchDiffSinceMergeBase,
    /// No merge-base; the surface reflects only the working tree and index.
    WorkingTreeAndIndex,
    /// No HEAD and no local changes: there is nothing to derive a source from.
    Unknown,
}

/// Whether Git is in the middle of an operation, read from the marker files
/// in the git dir; no git process is started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitOperation {
    None,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
    /// The git dir is not known, so neither is whether an operation runs.
    Unverifiable {
        reason: String,
    },
}

impl GitOperation {
    fn of(git: &GitState) -> Self {
        let Some(git_dir) = git.git_dir.as_ref().map(|dir| git.repo_root.join(dir)) else {
            return Self::Unverifiable {
                reason: "git_dir_unavailable".to_string(),
            };
        };
        if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
            Self::Rebase
        } else if git_dir.join("MERGE_HEAD").exists() {
            Self::Merge
        } else if git_dir.join("CHERRY_PICK_HEAD").exists() {
            Self::CherryPick
        } else if git_dir.join("REVERT_HEAD").exists() {
            Self::Revert
        } else if git_dir.join("BISECT_LOG").exists() {
            Self::Bisect
        } else {
            Self::None
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadFirstEntry {
    #[serde(with = "crate::path_codec::one")]
    pub path: PathBuf,
    pub reason: String,
}

impl ContextPacket {
    pub fn config_default_budget(&self) -> Option<usize> {
        self.default_budget
    }
}

pub const IDENTITY_SCHEMA: &str = "toimija-identity.v1";

/// What a repository says it is: the packet's `repo` object, from
/// `.toimija/repo.yaml` alone, with no Git state collected. For a tool that
/// asks only that (ohjaa's perimeter): `enter --identity --json`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Identity {
    pub schema: String,
    pub repo: RepoInfo,
}

/// The identity of the repository at `repo_root`, exactly as the packet
/// worked out there carries it in `repo`: the same configuration, loaded the
/// same way (a broken repo.yaml fails here as it fails the packet), and the
/// same defaults when there is none.
pub fn identity(repo_root: &Path) -> anyhow::Result<Identity> {
    let config =
        RepoConfig::load_optional(repo_root)?.unwrap_or_else(|| RepoConfig::default_for(repo_root));
    Ok(Identity {
        schema: IDENTITY_SCHEMA.to_string(),
        repo: RepoInfo::from_config(&config, repo_root),
    })
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// The warning prefix `work_out` pushes for each handover that could not be
/// read; `enter` exits 4 when one is present (WP-08B TOI-002: unreadable
/// handovers are partial status, not a clean packet).
pub const HANDOVER_UNREADABLE_PREFIX: &str = "works: handover unreadable: ";

/// Read the Git state of `worktree` once and work the packet out from it.
/// The packet names no session; [`for_ambient_session`] or the caller adds one.
/// What it says of the clone beyond this worktree — the handover of the work
/// checked out here, the works in the main working copy, which worktrees are
/// finished — is read from files in the common git dir and the worktrees.
pub fn work_out(
    runner: &impl CommandRunner,
    worktree: &git::Worktree,
    for_diff: bool,
) -> anyhow::Result<ContextPacket> {
    let collected = git::collect(runner, worktree).context("failed to read the Git state")?;
    let mut packet =
        compile_packet(&collected, for_diff).context("failed to work out the packet")?;
    let common = worktree.common_dir.as_deref();
    let (handovers, unreadable) = common.map(crate::work::handovers).unwrap_or_default();
    for reason in unreadable {
        packet
            .warnings
            .push(format!("{HANDOVER_UNREADABLE_PREFIX}{reason}"));
    }
    if let (Some(common), Some(branch)) = (common, packet.git.branch.as_deref()) {
        packet.handover = crate::work::read_handover(common, branch);
    }
    let main_copy = common.filter(|common| is_main(worktree, common));
    let sessions = main_copy.and_then(|common| {
        match crate::sessions::clone_report(
            runner,
            &worktree.root,
            Some(common),
            &crate::sessions::Outside::Skipped,
        ) {
            Ok(sessions) => Some(sessions),
            // The packet is still worked out; the works are what is missing.
            Err(error) => {
                packet.warnings.push(format!(
                    "works not read: the sessions could not be read: {error:#}"
                ));
                None
            }
        }
    });
    let has_sessions = sessions.as_ref().is_some_and(|sessions| {
        !sessions.sessions.is_empty()
            || sessions
                .elsewhere
                .iter()
                .any(|other| other.found == crate::sessions::Found::Worktree)
    });
    let has_works = main_copy.is_some() && (!handovers.is_empty() || has_sessions);
    // The same file-based default branch the workspace uses, with its full
    // ref. A reftable clone's ref files name nothing; the Git section has
    // already found the base with git, so ask it for the full ref then.
    // WP-08B TOI-003: a failed lookup is said, not read as no default branch.
    let git_base_known = packet.git.base.is_some();
    let mut base_lookup_failed: Option<String> = None;
    let mut base_gaps: Vec<String> = Vec::new();
    let base = common
        .and_then(|common| crate::work::default_branch(common, &mut base_gaps))
        .or_else(|| {
            git_base_known.then_some(())?;
            match crate::git::default_branch_full(runner, &worktree.root) {
                Ok(Some((name, full))) => Some(crate::work::DefaultBranch { name, full }),
                Ok(None) => None,
                Err(reason) => {
                    base_lookup_failed = Some(reason);
                    None
                }
            }
        });
    for reason in base_gaps {
        packet.warnings.push(format!("in-base work: {reason}"));
    }
    if let Some(reason) = base_lookup_failed {
        packet.warnings.push(format!(
            "in-base work: the default branch could not be determined: {reason}"
        ));
    }
    let branch = packet.git.branch.clone();
    let on_trunk = match (&base, branch.as_deref()) {
        (Some(base), Some(branch)) => base.local_name() == branch,
        _ => false,
    };
    let mut in_base = crate::work::BaseReport::default();
    if let (Some(common), Some(base)) = (
        common,
        base.as_ref()
            .filter(|_| has_works || (branch.is_some() && !on_trunk)),
    ) {
        in_base = crate::work::base_report(runner, &worktree.root, common, base, &handovers);
        for gap in in_base.gaps() {
            packet.warnings.push(format!("in-base work: {gap}"));
        }
        if !on_trunk {
            packet.in_base = branch.as_deref().and_then(|branch| in_base.get(branch));
        }
    } else if has_works && base.is_none() {
        packet.warnings.push(
            "in-base work: no default branch (origin/HEAD, origin/main, origin/master, \
             main, master)"
                .to_string(),
        );
    }
    if let (Some(common), Some(sessions)) = (main_copy, sessions.as_ref()) {
        let (works, more_works, more_in_base) =
            crate::work::of_clone(sessions, common, &handovers, &in_base);
        packet.works = works;
        packet.more_works = more_works;
        packet.more_in_base = more_in_base;
        if let Some(reason) = sessions.coverage.reason.as_deref() {
            packet.warnings.push(format!("works: {reason}"));
        }
    }
    let finished = crate::worktrees::find(runner, worktree, || {
        crate::sessions::clone_report(
            runner,
            &worktree.root,
            common,
            &crate::sessions::outside(runner),
        )
        .map(|report| report.held)
        .unwrap_or_else(|error| crate::sessions::Held {
            unknown: Some(format!("{error:#}")),
            ..Default::default()
        })
    });
    packet.warnings.extend(finished.warning());
    packet.finished_worktrees = finished.worktrees;
    Ok(packet)
}

/// Whether `worktree` is its clone's main working copy: its own git dir is
/// the common one.
fn is_main(worktree: &git::Worktree, common: &Path) -> bool {
    match (
        worktree
            .absolute_git_dir
            .as_deref()
            .map(std::fs::canonicalize),
        std::fs::canonicalize(common),
    ) {
        (Some(Ok(own)), Ok(common)) => own == common,
        _ => false,
    }
}

/// Under `toimija run`, the session this process runs in, as its marker in
/// this repository says now: its intent, scope and entry branch and HEAD.
/// `None` outside a session, and for a session whose process is gone.
pub fn for_ambient_session(packet: &mut ContextPacket) {
    let Some((_, dir)) = crate::session::ambient_session(&packet.git.repo_root) else {
        return;
    };
    match crate::session::load_marker(&dir) {
        Ok(marker) => packet.session = Some(SessionBlock::of(&marker)),
        Err(error) => {
            tracing::warn!(event = "toimija.session.marker_unreadable", error = %format!("{error:#}"))
        }
    }
}

/// Compile the packet from one collection of the Git state. The
/// configuration, the repo kind, what to read first and the validation plan
/// are read from the worktree now; no git process is started.
pub fn compile_packet(collected: &git::Collected, for_diff: bool) -> anyhow::Result<ContextPacket> {
    let mut git = collected.state.clone();
    let mut warnings = collected.warnings.clone();
    normalize_git_state(&mut git);
    let config = RepoConfig::load_optional(&git.repo_root)?
        .unwrap_or_else(|| RepoConfig::default_for(&git.repo_root));
    let repo_kind = repo::detect_repo_kind(&git.repo_root);
    let workspace = main_working_copy(&git.repo_root, git.git_dir.as_deref())
        .and_then(|main| crate::workspace::membership(&main));
    let safe_to_ignore = stable_paths(config.context.safe_to_ignore.clone());
    let ignore_rules = effective_ignore_rules(&safe_to_ignore);
    let secondary_scan = repo::detect_secondary_langs(&git.repo_root, repo_kind, |path| {
        matches_safe_to_ignore(path, &ignore_rules)
    });
    if secondary_scan.truncated {
        warnings.push("Secondary-language scan stopped at its 4096-entry limit.".to_string());
    } else if secondary_scan.incomplete {
        warnings
            .push("Secondary-language scan was incomplete due to unreadable paths.".to_string());
    }
    if repo_kind == RepoKind::Generic {
        warnings.push("Repo kind is generic; no recognized root manifest was found.".to_string());
    }
    if config.repo.role.trim().is_empty() {
        warnings.push("Missing product role in .toimija/repo.yaml.".to_string());
    }
    if config.boundaries.is_empty() {
        warnings.push("Missing product boundaries in .toimija/repo.yaml.".to_string());
    }
    if matches!(repo_kind, RepoKind::Rust) && git.repo_root.join("mix.exs").exists() {
        warnings.push(
            "Both Rust and Elixir markers detected; Rust chosen deterministically.".to_string(),
        );
    }
    let adapter = crate::adapters::for_kind(repo_kind);
    let mut validation_plan = adapter.validation_plan(&git.repo_root, &config);
    for note in &validation_plan.notes {
        if note.contains("inferred") {
            warnings.push(note.clone());
        }
    }
    // Effective ignore set = the repo's configured rules plus a small built-in
    // set of build/vendor dirs. Applied live (derived each run), not seeded into
    // repo.yaml, so it tracks the repo as it changes and never drifts. The
    // rendered `safe_to_ignore` field stays the user's configured rules only.
    let changed = filter_ignored(all_changed(&git), &ignore_rules);
    let changed_surface_source = changed_surface_source(&git);
    debug!(
        event = "toimija.git.changed_surface.selected",
        source = ?changed_surface_source,
        files = changed.len()
    );
    let changed_surface: Vec<PathBuf> = changed.iter().map(|file| file.path.clone()).collect();
    // Enrich the plan with a focused tier now that the changed surface is known.
    // The base plan (config- or kind-derived) is whole-repo; this adds advisory
    // commands scoped to what actually changed, rendered above the Fast tier.
    // A declared gate owns its selection. Never infer a replacement.
    if validation_plan.gate.is_none() {
        validation_plan.focused = adapter.focused_validation(&git.repo_root, &changed_surface);
    }
    // Which changed paths wait for a person is judged on every path git
    // lists, before any exclusion: a path the contract says waits for a
    // person waits wherever it is.
    let (changed_here, missing) = landing_paths(&git);
    if validation_plan.gate.is_some() {
        let complete = missing.is_none()
            && !changed_here
                .iter()
                .any(|p| matches_safe_to_ignore(p, &ignore_rules));
        if let Some(cmd) = complete
            .then(|| crate::validate::selection(&changed_here))
            .flatten()
        {
            validation_plan.fast.insert(0, cmd);
        } else if !changed_here.is_empty() {
            validation_plan
                .notes
                .push("Cannot display every changed path safely; use the full gate.".into());
        }
    }
    if let Some(land) = validation_plan
        .gate
        .as_mut()
        .and_then(|gate| gate.land.as_mut())
    {
        let notes = land.judge(changed_here.clone(), missing);
        validation_plan.notes.extend(notes);
    }
    // Whether or not a gate remains to be named: a contract edited, renamed
    // or deleted may change what its land means.
    validation_plan
        .notes
        .extend(crate::land::contract_changed(&changed_here));
    let read_first = read_first(
        &git.repo_root,
        &config,
        adapter.as_ref(),
        &changed,
        &mut warnings,
    );
    warnings = stable_strings(warnings);
    let git_operation = GitOperation::of(&git);
    let packet = ContextPacket {
        schema: CONTEXT_SCHEMA.to_string(),
        repo: RepoInfo::from_config(&config, &git.repo_root),
        repo_kind,
        secondary_languages: secondary_scan.languages,
        git,
        changed_surface,
        changed_surface_source,
        read_first,
        safe_to_ignore,
        validation_plan,
        warnings,
        git_operation,
        for_diff,
        default_budget: Some(config.context.default_budget),
        session: None,
        // The work's handover is kept in the common git dir: `work_out` adds it.
        handover: None,
        in_base: None,
        works: Vec::new(),
        more_works: 0,
        more_in_base: 0,
        finished_worktrees: Vec::new(),
        workspace,
        // Composed by the caller that renders the packet (`enter`), which
        // asks `gh` and sykli through the bounded runner.
        pr: None,
    };
    debug!(
        event = "toimija.context.git_section.rendered",
        branch = packet.git.branch.as_deref().unwrap_or("none"),
        detached = packet.git.detached
    );
    info!(
        event = "toimija.context.rendered",
        repo_kind = ?packet.repo_kind,
        warnings = packet.warnings.len()
    );
    Ok(packet)
}

/// Decide how to describe the changed surface. A merge-base means we can speak
/// to the branch surface; otherwise we only have the working tree and index;
/// with neither HEAD nor local changes there is nothing to source from.
fn changed_surface_source(git: &GitState) -> ChangedSurfaceSource {
    let has_local_changes = !git.staged_files.is_empty()
        || !git.unstaged_files.is_empty()
        || !git.untracked_files.is_empty()
        || !git.branch_files.is_empty();
    // The surface reflects the branch diff only when commits since the merge-base
    // actually contributed files. A merge-base that equals HEAD (branch sitting
    // at its base) with only working-tree dirt is working-tree, not branch diff.
    if !git.branch_files.is_empty() {
        ChangedSurfaceSource::BranchDiffSinceMergeBase
    } else if git.head_oid.is_some() || has_local_changes {
        ChangedSurfaceSource::WorkingTreeAndIndex
    } else {
        ChangedSurfaceSource::Unknown
    }
}

fn all_changed(git: &GitState) -> Vec<ChangedFile> {
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for file in git
        .staged_files
        .iter()
        .chain(git.unstaged_files.iter())
        .chain(git.branch_files.iter())
        .cloned()
        .chain(git.untracked_files.iter().cloned().map(|path| ChangedFile {
            path,
            status: git::ChangeStatus::Untracked,
            index_entry: None,
            original_path: None,
            similarity: None,
        }))
    {
        if seen.insert(file.path.clone()) {
            files.push(file);
        }
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

/// Every path the working copy and its branch change that is known, from
/// the repository's root, as git lists them: committed since the merge-base,
/// staged, unstaged, untracked and in conflict, a rename by both its paths.
/// Nothing is filtered out. With them, why the branch's changes are not
/// among them, where they are not known.
fn landing_paths(git: &GitState) -> (Vec<PathBuf>, Option<String>) {
    let coverage = &git.branch_diff_coverage;
    let missing = (!coverage.is_available()).then(|| {
        format!(
            "the branch's changes since the merge-base are not known ({})",
            coverage.reason.as_deref().unwrap_or("not read")
        )
    });
    let committed: &[ChangedFile] = if missing.is_none() {
        &git.branch_files
    } else {
        &[]
    };
    let changed = committed
        .iter()
        .chain(&git.staged_files)
        .chain(&git.unstaged_files)
        .flat_map(|file| std::iter::once(&file.path).chain(&file.original_path))
        .chain(&git.untracked_files)
        .chain(&git.conflicted_files)
        .cloned()
        .collect();
    (changed, missing)
}

/// The changed files that are the repository's work: not under a configured
/// or built-in exclusion, and not generated tool state (Toimija's own files,
/// which Git lists where the repository does not ignore them, and `.sykli/`), so neither the changed surface nor Read first sends an agent
/// to a packet or a receipt.
fn filter_ignored(files: Vec<ChangedFile>, safe_to_ignore: &[PathBuf]) -> Vec<ChangedFile> {
    files
        .into_iter()
        .filter(|file| git::is_work(&file.path))
        .filter(|file| !matches_safe_to_ignore(&file.path, safe_to_ignore))
        .collect()
}

pub(crate) fn normalize_git_state(git: &mut GitState) {
    sort_changed_files(&mut git.staged_files);
    sort_changed_files(&mut git.unstaged_files);
    sort_changed_files(&mut git.branch_files);
    git.untracked_files = stable_paths(std::mem::take(&mut git.untracked_files));
    git.conflicted_files = stable_paths(std::mem::take(&mut git.conflicted_files));
    git.conflict_entries
        .sort_by(|left, right| left.path.cmp(&right.path));
    git.conflict_entries
        .dedup_by(|left, right| left.path == right.path);
}

fn sort_changed_files(files: &mut Vec<ChangedFile>) {
    files.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(status_rank(&left.status).cmp(&status_rank(&right.status)))
    });
    files.dedup_by(|left, right| left.path == right.path && left.status == right.status);
}

fn status_rank(status: &git::ChangeStatus) -> u8 {
    match status {
        git::ChangeStatus::Added => 0,
        git::ChangeStatus::Modified => 1,
        git::ChangeStatus::Deleted => 2,
        git::ChangeStatus::Renamed => 3,
        git::ChangeStatus::Copied => 4,
        git::ChangeStatus::Untracked => 5,
        git::ChangeStatus::Unknown(_) => 6,
    }
}

fn stable_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Build/vendor directories Toimija always treats as noise, matched as a path
/// segment anywhere in the tree. Kept small and near-universal — these are build
/// output or vendored deps, not product source. Applied live every run.
const BUILTIN_ARTIFACT_DIRS: &[&str] = &["target", "_build", "deps", "node_modules", "vendor"];

pub(crate) fn effective_ignore_rules(configured: &[PathBuf]) -> Vec<PathBuf> {
    let mut rules: Vec<PathBuf> = configured.to_vec();
    rules.extend(BUILTIN_ARTIFACT_DIRS.iter().map(PathBuf::from));
    rules
}

pub(crate) fn matches_safe_to_ignore(path: &Path, rules: &[PathBuf]) -> bool {
    let path_segments = normal_segments(path);
    rules
        .iter()
        .any(|rule| rule_matches_segments(&path_segments, rule))
}

/// A rule matches when its directory segments appear as a contiguous run of
/// components anywhere in the path. So `target` matches `a/b/target/x` but not
/// `targeted.rs` or `targets/`, and `deploy/container` matches only a real
/// `deploy/container/...` sequence. Component-wise, never substring.
fn rule_matches_segments(path_segments: &[&std::ffi::OsStr], rule: &Path) -> bool {
    let rule_segments = normal_segments(rule);
    if rule_segments.is_empty() {
        return false;
    }
    path_segments
        .windows(rule_segments.len())
        .any(|window| window == rule_segments.as_slice())
}

/// Normal path components only — drops `/`, `.`, and `..` and any trailing
/// separator, so `./target/` and `target` compare equal.
fn normal_segments(path: &Path) -> Vec<&std::ffi::OsStr> {
    path.components()
        .filter_map(|component| match component {
            std::path::Component::Normal(segment) => Some(segment),
            _ => None,
        })
        .collect()
}

fn stable_strings(strings: Vec<String>) -> Vec<String> {
    strings
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// What to read first: the repository's own list (`context.read_first`, then
/// `important_docs`) first, so a wide branch can never push it out of a capped
/// rendering, then the changed files, then their companion tests. A path
/// appears once, under the first reason that names it.
fn read_first(
    repo_root: &Path,
    config: &RepoConfig,
    adapter: &dyn LanguageAdapter,
    changed: &[ChangedFile],
    warnings: &mut Vec<String>,
) -> Vec<ReadFirstEntry> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for path in &config.context.read_first {
        if repo_root.join(path).exists() {
            if seen.insert(path.clone()) {
                entries.push(ReadFirstEntry {
                    path: path.clone(),
                    reason: "repo config".to_string(),
                });
            }
        } else {
            warnings.push(format!(
                "Configured read_first path does not exist: {}",
                path.display()
            ));
        }
    }
    for doc in &config.context.important_docs {
        if repo_root.join(doc).exists() && seen.insert(doc.clone()) {
            entries.push(ReadFirstEntry {
                path: doc.clone(),
                reason: "important doc".to_string(),
            });
        }
    }
    for file in changed {
        if seen.insert(file.path.clone()) {
            entries.push(ReadFirstEntry {
                path: file.path.clone(),
                reason: "changed".to_string(),
            });
        }
    }
    let mut hints = adapter.read_first_hints(repo_root, changed);
    hints.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    for (path, reason) in hints {
        if seen.insert(path.clone()) {
            entries.push(ReadFirstEntry { path, reason });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::generic::GenericAdapter;
    use crate::git::{ChangeStatus, ChangedFile};

    #[test]
    fn read_first_lists_configured_docs_before_changed_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("README.md"), "docs").unwrap();
        let mut config = RepoConfig::default();
        config.context.important_docs = vec![PathBuf::from("README.md")];
        let changed = vec![ChangedFile {
            path: PathBuf::from("src/lib.rs"),
            status: ChangeStatus::Modified,
            index_entry: None,
            original_path: None,
            similarity: None,
        }];
        let mut warnings = Vec::new();
        let entries = read_first(
            temp.path(),
            &config,
            &GenericAdapter,
            &changed,
            &mut warnings,
        );
        let paths: Vec<&Path> = entries.iter().map(|entry| entry.path.as_path()).collect();
        assert_eq!(paths, [Path::new("README.md"), Path::new("src/lib.rs")]);
        assert!(warnings.is_empty());
    }

    #[test]
    fn read_first_includes_configured_paths_and_warns_when_missing() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("docs")).unwrap();
        std::fs::write(temp.path().join("docs/architecture.md"), "arch").unwrap();
        let mut config = RepoConfig::default();
        config.context.read_first = vec![
            PathBuf::from("docs/architecture.md"),
            PathBuf::from("docs/missing.md"),
        ];
        let mut warnings = Vec::new();

        let entries = read_first(temp.path(), &config, &GenericAdapter, &[], &mut warnings);

        assert!(entries.iter().any(|entry| {
            entry.path == Path::new("docs/architecture.md") && entry.reason == "repo config"
        }));
        assert_eq!(
            warnings,
            vec!["Configured read_first path does not exist: docs/missing.md"]
        );
    }

    #[test]
    fn safe_to_ignore_filters_changed_paths_by_prefix() {
        let files = vec![
            ChangedFile {
                path: PathBuf::from("src/lib.rs"),
                status: ChangeStatus::Modified,
                index_entry: None,
                original_path: None,
                similarity: None,
            },
            ChangedFile {
                path: PathBuf::from("target/debug/build.log"),
                status: ChangeStatus::Untracked,
                index_entry: None,
                original_path: None,
                similarity: None,
            },
            ChangedFile {
                path: PathBuf::from("_build/dev/app.beam"),
                status: ChangeStatus::Untracked,
                index_entry: None,
                original_path: None,
                similarity: None,
            },
        ];

        let filtered = filter_ignored(files, &[PathBuf::from("target/"), PathBuf::from("_build")]);

        assert_eq!(
            filtered
                .iter()
                .map(|file| file.path.as_path())
                .collect::<Vec<_>>(),
            vec![Path::new("src/lib.rs")]
        );
    }

    #[test]
    fn ignore_matching_is_segment_aware_not_substring() {
        let rules = [PathBuf::from("target/")];
        // Nested anywhere in the tree is ignored.
        assert!(matches_safe_to_ignore(
            Path::new("test_projects/rust_test/target/debug/junk.o"),
            &rules
        ));
        assert!(matches_safe_to_ignore(Path::new("target/x"), &rules));
        // Substring / sibling names are NOT ignored — component match only.
        assert!(!matches_safe_to_ignore(
            Path::new("a/b/targeted.rs"),
            &rules
        ));
        assert!(!matches_safe_to_ignore(Path::new("targets/x"), &rules));
        assert!(!matches_safe_to_ignore(Path::new("src/lib.rs"), &rules));
    }

    #[test]
    fn multi_segment_rules_match_contiguous_sequence() {
        let rules = [PathBuf::from("deploy/container")];
        assert!(matches_safe_to_ignore(
            Path::new("deploy/container/app.toml"),
            &rules
        ));
        // Only the full sequence matches; a partial tail does not.
        assert!(!matches_safe_to_ignore(
            Path::new("container/app.toml"),
            &rules
        ));
    }

    #[test]
    fn builtin_artifact_dirs_are_filtered_even_with_empty_config() {
        let rules = effective_ignore_rules(&[]);
        // No configured rules, yet built-in build/vendor dirs are ignored live.
        assert!(matches_safe_to_ignore(
            Path::new("test_projects/rust_test/target/x"),
            &rules
        ));
        assert!(matches_safe_to_ignore(
            Path::new("apps/foo/_build/y"),
            &rules
        ));
        assert!(matches_safe_to_ignore(Path::new("deps/grpc/z"), &rules));
        assert!(matches_safe_to_ignore(
            Path::new("web/node_modules/pkg/i.js"),
            &rules
        ));
        assert!(matches_safe_to_ignore(
            Path::new("vendor/pkg/lib.rs"),
            &rules
        ));
        // Real source survives.
        assert!(!matches_safe_to_ignore(Path::new("lib/foo/bar.ex"), &rules));
    }

    #[test]
    fn context_ordering_rules_are_stable() {
        let mut git = GitState {
            repo_root: PathBuf::from("/repo"),
            git_dir: None,
            branch: Some("main".to_string()),
            head_oid: Some("abc".to_string()),
            upstream: None,
            ahead: None,
            behind: None,
            ahead_behind_ref: None,
            base: None,
            merge_base: None,
            detached: false,
            dirty: true,
            staged_files: vec![
                ChangedFile {
                    path: PathBuf::from("src/z.rs"),
                    status: ChangeStatus::Modified,
                    index_entry: None,
                    original_path: None,
                    similarity: None,
                },
                ChangedFile {
                    path: PathBuf::from("src/a.rs"),
                    status: ChangeStatus::Added,
                    index_entry: None,
                    original_path: None,
                    similarity: None,
                },
            ],
            unstaged_files: vec![ChangedFile {
                path: PathBuf::from("src/a.rs"),
                status: ChangeStatus::Modified,
                index_entry: None,
                original_path: None,
                similarity: None,
            }],
            untracked_files: vec![PathBuf::from("notes.md"), PathBuf::from("notes.md")],
            conflicted_files: vec![PathBuf::from("b.txt"), PathBuf::from("a.txt")],
            conflict_entries: Vec::new(),
            branch_files: vec![
                ChangedFile {
                    path: PathBuf::from("src/z.rs"),
                    status: ChangeStatus::Modified,
                    index_entry: None,
                    original_path: None,
                    similarity: None,
                },
                ChangedFile {
                    path: PathBuf::from("src/a.rs"),
                    status: ChangeStatus::Added,
                    index_entry: None,
                    original_path: None,
                    similarity: None,
                },
            ],
            branch_diff_coverage: crate::coverage::Coverage::unrecorded(),
            recent_commits: Vec::new(),
            identity_gaps: Vec::new(),
        };

        normalize_git_state(&mut git);
        assert_eq!(
            git.branch_files
                .iter()
                .map(|file| file.path.as_path())
                .collect::<Vec<_>>(),
            vec![Path::new("src/a.rs"), Path::new("src/z.rs")]
        );
        assert_eq!(
            git.staged_files
                .iter()
                .map(|file| file.path.as_path())
                .collect::<Vec<_>>(),
            vec![Path::new("src/a.rs"), Path::new("src/z.rs")]
        );
        assert_eq!(
            git.conflicted_files,
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
        );

        let changed = all_changed(&git);
        assert_eq!(
            changed
                .iter()
                .map(|file| file.path.as_path())
                .collect::<Vec<_>>(),
            vec![
                Path::new("notes.md"),
                Path::new("src/a.rs"),
                Path::new("src/z.rs")
            ]
        );
        assert_eq!(
            stable_strings(vec!["z".to_string(), "a".to_string(), "a".to_string()]),
            vec!["a".to_string(), "z".to_string()]
        );
    }
}
