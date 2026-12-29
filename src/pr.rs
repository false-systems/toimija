//! PR context for the branch checked out here: where its open pull request
//! stands (WP-13, toimija#333; the owner-approved fold-in of 2026-12-29,
//! "PR context for agents" — CodeRabbit-style status composed into the
//! agent's context instead of a web page).
//!
//! One bounded `gh pr list` read detects an open PR for the branch; one
//! bounded `sykli status --pr N --json` read composes its review, gate and
//! CI state from the `sykli-status-pr.v1` contract, which sykli owns (see
//! `fixtures/sykli-status-pr.v1.fixture.PROVENANCE.md` for the alignment
//! status against the producer's code and what remains assumed). Toimija stays a read-only
//! composer: it writes nothing, posts nothing, merges nothing, and parses
//! no PR page — the JSON command is the machine surface; the verdict
//! comment on the PR is sykli's delivery for humans.
//!
//! Fail-closed coverage vocabulary — absent ≠ empty ≠ unreadable ≠ unknown:
//! - no GitHub remote in the clone's config, a detached HEAD, or an empty
//!   answer (no open PR for the branch): nothing to say; no block renders
//!   (silent absence is correct here).
//! - `gh` not installed, killed at the bound, failing, or answering
//!   unreadably: one line `PR state: unknown`; never a fabricated status,
//!   never a crash.
//! - `sykli status --pr` unreadable, failed, or not validating as
//!   `sykli-status-pr.v1`: the review, gate and CI states are unknown. A
//!   verdict — including `fine` — is displayed only from a record that
//!   parsed and validated (sykli-review.v1 rule 1: a parse failure is
//!   unreadable, never fine).
//!
//! Both reads go through [`crate::command::BoundedCommandRunner`] (issue
//! #328): deadline, output cap, kill and reap. The shared
//! [`crate::command::ProcessCommandRunner`] stays unbounded by decision;
//! these reads are the side-pane class. The clone must name a GitHub remote
//! in a `[remote "..."]` config section (read from the files, no git
//! process) before `gh` is asked at all, and only PRs whose head repository
//! matches that remote are displayed — a fork's PR with the same branch name
//! is never taken for the local branch's. A config that cannot be read says
//! unknown without asking: a read whose scope cannot be verified is not
//! made, and a clone with no GitHub remote cannot have a PR, so no read
//! happens there either — tests among them.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::command::CommandRunner;
use crate::git::Worktree;

/// The `sykli-status-pr.v1` schema this consumer reads.
const SYKLI_PR_SCHEMA: &str = "sykli-status-pr.v1";

/// The PR context of the branch checked out here, for the packet and the
/// side pane. `None` at the packet level is the silent absence: no GitHub
/// remote, a detached HEAD, or no open PR for the branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum PrContext {
    /// An open PR was found; its status is composed below.
    Open(PrStatus),
    /// `gh` could not be asked or did not answer readably. Said, never
    /// fabricated: the block renders one line, `PR state: unknown`.
    Unknown(String),
}

/// An open PR for the branch, with what sykli says of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrStatus {
    pub number: u64,
    /// The PR's head branch, as `gh` names it; empty where `gh` did not say.
    pub branch: String,
    pub title: String,
    /// The PR's state as `gh` reported it (`open`; the read filters on it).
    pub state: String,
    pub url: String,
    /// What sykli says of the PR, or why it could not be asked.
    pub status: StatusRead,
}

/// What `sykli status --pr N --json` said, or why it said nothing readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum StatusRead {
    /// A `sykli-status-pr.v1` record that parsed and validated.
    Read(PrRecord),
    /// sykli could not be asked, failed, or answered unreadably: every
    /// state is unknown, never a verdict.
    Unknown(String),
}

/// A validated `sykli-status-pr.v1` record. A word outside the contract's
/// set reads as `unknown` for that part, never as a verdict; a count that
/// is not a number is not displayed, never read as zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrRecord {
    /// The PR head commit the record answers for; rendered short beside the
    /// review so the reader sees what the verdict applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub review: ReviewRecord,
    pub gate: GateState,
    pub ci: CiState,
    /// Always serialized, empty included: a confirmed "nothing missing" must
    /// stay distinguishable from an incomplete record (review round 8,
    /// blocking — the empty list used to be dropped from the packet).
    pub missing: Vec<String>,
}

/// The review part of the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRecord {
    pub state: ReviewState,
    /// Displayed only where the state is `fresh`: a level beside any other
    /// state says nothing of the PR as it stands (the graph reads a stale
    /// review the same way).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Fresh,
    Stale,
    Unreviewed,
    Unreadable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Fine,
    Look,
    Blocking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateState {
    Proven,
    Unproven,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    Green,
    Failing,
    Pending,
    Unknown,
}

/// One row of the block, with how loudly it is said. The enter packet and
/// the side pane render the same words from these, so the two cannot drift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    pub tone: RowTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowTone {
    Plain,
    Warn,
    Dim,
}

/// The PR context of the branch `branch` checked out at `worktree`, or
/// `None` where there is nothing to ask about. Every read is bounded.
pub fn context(
    runner: &dyn CommandRunner,
    worktree: &Worktree,
    branch: Option<&str>,
) -> Option<PrContext> {
    let branch = branch?;
    for_branch(
        runner,
        &worktree.root,
        worktree.absolute_git_dir.as_deref(),
        worktree.common_dir.as_deref(),
        branch,
    )
}

/// As [`context`], from the parts the side pane has read from files: the
/// working copy's root, its git dir and the clone's common dir.
pub fn for_branch(
    runner: &dyn CommandRunner,
    root: &Path,
    git_dir: Option<&Path>,
    common_dir: Option<&Path>,
    branch: &str,
) -> Option<PrContext> {
    match github_remote(git_dir, common_dir, branch) {
        // No GitHub remote in the clone's config: no PR can exist here —
        // silent absence, and no network read where none can answer.
        GitHubRemote::None => None,
        // The config could not be read, or a GitHub remote's url could not
        // be parsed: whether this clone has a verifiable GitHub remote is
        // unknown. Said as unknown WITHOUT asking `gh` — a read whose scope
        // cannot be verified is not made at all (review round 1, look).
        GitHubRemote::Unknown(why) => Some(PrContext::Unknown(why)),
        GitHubRemote::Named { name, owner, repo } => {
            match open_pr(runner, root, branch, &owner, &repo) {
                // No open PR of this repository for the branch: silent absence.
                Ok(None) => None,
                Ok(Some(pr)) => Some(PrContext::Open(compose(runner, root, pr, &name))),
                Err(reason) => Some(PrContext::Unknown(reason)),
            }
        }
    }
}

/// What the clone's config says about a GitHub remote, read from the config
/// files themselves — no git process. A linked worktree keeps the shared
/// config in the common dir; its own git dir may carry a worktree-specific
/// one.
#[derive(Debug)]
enum GitHubRemote {
    /// A `[remote "..."]` url names github.com, with the remote's name and
    /// the owner and repository parsed from it — the name pins every later
    /// read (`--repo`, `sykli status --pr … --remote`) to this repository,
    /// and the owner/repository the answer is verified against.
    Named {
        name: String,
        owner: String,
        repo: String,
    },
    /// Every readable config was read and no remote names github.com.
    None,
    /// A config could not be read, or a GitHub remote's url names no
    /// owner/repository: unknown, never assumed either way.
    Unknown(String),
}

fn github_remote(git_dir: Option<&Path>, common_dir: Option<&Path>, branch: &str) -> GitHubRemote {
    let mut remotes: Vec<(String, String)> = Vec::new();
    let mut branch_remotes: Vec<(String, String)> = Vec::new();
    let mut unreadable: Option<String> = None;
    let mut worktree_config = false;
    let mut has_include = false;
    // Git reads the common config first, then the worktree's own — and, only
    // when extensions.worktreeConfig is set, config.worktree from the
    // worktree's own git dir, whose values override the earlier files for
    // the same key. Reading the same files in the same order keeps the scope
    // the resolution gh itself makes (review round 8, blocking: ignoring
    // config.worktree could scope the lookup to the wrong repository).
    for dir in [common_dir, git_dir].into_iter().flatten() {
        let path = dir.join("config");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let parsed = config_scope(&text);
                worktree_config |= parsed.worktree_config;
                has_include |= parsed.has_include;
                push_first_wins(&mut remotes, parsed.remotes);
                upsert_all(&mut branch_remotes, parsed.branch_remotes);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                if unreadable.is_none() {
                    unreadable = Some(format!("{} could not be read: {error}", path.display()));
                }
            }
        }
    }
    if worktree_config {
        // The extension is set, so git reads config.worktree; where the
        // worktree's git dir cannot be named or the file cannot be read,
        // the scope is unverifiable.
        match git_dir {
            Some(dir) => {
                let path = dir.join("config.worktree");
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let parsed = config_scope(&text);
                        has_include |= parsed.has_include;
                        push_first_wins(&mut remotes, parsed.remotes);
                        upsert_all(&mut branch_remotes, parsed.branch_remotes);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        if unreadable.is_none() {
                            unreadable =
                                Some(format!("{} could not be read: {error}", path.display()));
                        }
                    }
                }
            }
            None => {
                if unreadable.is_none() {
                    unreadable = Some(
                        "extensions.worktreeConfig is set but the worktree's git dir cannot be named"
                            .to_string(),
                    );
                }
            }
        }
    }
    // Any config file that could not be read keeps the scope unverifiable:
    // unknown WITHOUT asking `gh` — a read whose scope cannot be verified is
    // not made at all (review round 8, blocking).
    if let Some(why) = unreadable {
        return GitHubRemote::Unknown(why);
    }
    // A config that includes other files names settings this read does not
    // see: git reads the included file (conditionally, for includeIf), so
    // the scope cannot be verified while one is present — unknown WITHOUT
    // asking `gh` (review round 11, class sweep of the round-8 rule; the
    // included path is never echoed).
    if has_include {
        return GitHubRemote::Unknown(
            "the config includes other files, which this read does not follow: the scope cannot be verified"
                .to_string(),
        );
    }
    // The scope every read is verified against: the remote the branch
    // tracks, else origin, else the first remote — the same resolution gh
    // itself makes, so a multi-remote clone is never verified against the
    // wrong remote (review round 2, blocking).
    let scope_name = branch_remotes
        .iter()
        .find(|(name, _)| name == branch)
        .map(|(_, remote)| remote.clone())
        .or_else(|| {
            remotes
                .iter()
                .any(|(name, _)| name == "origin")
                .then(|| "origin".to_string())
        })
        .or_else(|| remotes.first().map(|(name, _)| name.clone()));
    let Some(name) = scope_name else {
        return GitHubRemote::None;
    };
    let Some((_, url)) = remotes.iter().find(|(remote, _)| remote == &name) else {
        // The configured remote value is never echoed either: git allows it
        // to be a direct url, which can carry embedded credentials (review
        // round 3, blocking).
        return GitHubRemote::Unknown(
            "the branch's configured remote names no url in the config".to_string(),
        );
    };
    if !github_host(url) {
        // The scope remote is observed not to be GitHub: no GitHub PR scope
        // for this branch — an observed absence, not a guess.
        return GitHubRemote::None;
    }
    match owner_repo_of(url) {
        Some((owner, repo)) => GitHubRemote::Named { name, owner, repo },
        // The raw url is never echoed into a diagnostic: it can carry
        // embedded credentials (review round 2, blocking).
        None => {
            GitHubRemote::Unknown("a GitHub remote's url names no owner/repository".to_string())
        }
    }
}

/// The remotes and branch remotes a git config text declares, from its
/// `[remote "..."]` and `[branch "..."]` sections and no others: a
/// submodule's url or an `insteadOf` base naming github.com is not this
/// clone's remote and must not trigger a `gh` read (review round 1, look).
struct ConfigScope {
    /// (name, url) in config order.
    remotes: Vec<(String, String)>,
    /// (branch, remote name).
    branch_remotes: Vec<(String, String)>,
    /// Whether the text sets extensions.worktreeConfig, which makes git read
    /// config.worktree from the worktree's own git dir after these files.
    worktree_config: bool,
    /// Whether the text has an `[include]`/`[includeIf]` section — git reads
    /// the included file, this read does not, so the scope is unverifiable.
    has_include: bool,
}

fn config_scope(config: &str) -> ConfigScope {
    let mut scope = ConfigScope {
        remotes: Vec::new(),
        branch_remotes: Vec::new(),
        worktree_config: false,
        has_include: false,
    };
    let mut section = String::new();
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // A section header may carry a trailing comment —
            // `[extensions] # per-worktree settings` is still the
            // extensions section (review round 10, blocking).
            section = strip_comment(line).trim().to_string();
            continue;
        }
        // Comment lines are not settings.
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        // A bare key (no `=`) is boolean true in git — a bare
        // `worktreeConfig` enables the extension all the same (review
        // round 9, blocking).
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (key.trim(), config_value(value)),
            None => (line, "true".to_string()),
        };
        // The section is a single value, so at most one of these matches.
        // Section KEYWORDS are case-insensitive in git — `[Branch "work"]`
        // is the branch section — while the quoted name is not (review
        // round 11, look).
        let keyword = section_keyword(&section);
        if keyword.eq_ignore_ascii_case("remote") && key.eq_ignore_ascii_case("url") {
            if let Some(name) = section_subsection(&section) {
                scope.remotes.push((name.to_string(), value));
            }
        } else if keyword.eq_ignore_ascii_case("branch") && key.eq_ignore_ascii_case("remote") {
            if let Some(name) = section_subsection(&section) {
                scope.branch_remotes.push((name.to_string(), value));
            }
        } else if keyword.eq_ignore_ascii_case("extensions")
            && key.eq_ignore_ascii_case("worktreeConfig")
            && matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "yes" | "on" | "1"
            )
        {
            scope.worktree_config = true;
        } else if keyword.eq_ignore_ascii_case("include")
            || keyword.eq_ignore_ascii_case("includeif")
        {
            // Git reads the included file (conditionally, for includeIf);
            // this read does not follow includes, so the scope cannot be
            // verified while one is present (review round 11, class sweep
            // of the round-8 unreadable-config rule).
            scope.has_include = true;
        }
    }
    scope
}

/// The keyword of a `[keyword]` or `[keyword "name"]` header, up to the
/// first whitespace or closing bracket — git accepts any whitespace (a tab
/// included) between the keyword and a quoted name, and a tab-separated
/// header must not bypass the include guarantee or mis-select a remote
/// (review round 12, look).
fn section_keyword(section: &str) -> &str {
    let rest = section.strip_prefix('[').unwrap_or(section);
    let end = rest
        .find(|c: char| c.is_whitespace() || c == ']')
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The quoted name of a `[keyword "name"]` header; the name itself is
/// case-sensitive in git.
fn section_subsection(section: &str) -> Option<&str> {
    let start = section.find('"')? + 1;
    let end = section.rfind('"')?;
    (end > start).then(|| &section[start..end])
}

/// The value of a config line as git reads it: an inline comment (`#` or
/// `;`) outside quotes ends the value, and surrounding double quotes are
/// stripped with their backslash escapes — `worktreeConfig = true # enabled`
/// enables the extension all the same (review round 9, blocking).
/// The line without its trailing comment: `#` or `;` outside double quotes
/// starts a comment, on a setting line and on a section header alike.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_quotes = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b'\\' if in_quotes => i += 1, // the escaped byte inside quotes
            b'#' | b';' if !in_quotes => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

/// The value of a config line as git reads it: `#`/`;` outside quotes
/// start a comment, double-quoted segments keep their whitespace and
/// backslash escapes and CONCATENATE with unquoted parts
/// (`"https://github.com/acme/widget"-private.git` is one value,
/// `.../widget-private.git`), and leading/trailing whitespace outside
/// quotes is discarded (review round 10, look).
fn config_value(raw: &str) -> String {
    let mut chars: Vec<(char, bool)> = Vec::new(); // (char, inside quotes)
    let mut in_quotes = false;
    let mut iter = raw.chars();
    while let Some(c) = iter.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            '\\' if in_quotes => {
                if let Some(next) = iter.next() {
                    chars.push((next, true));
                }
            }
            '#' | ';' if !in_quotes => break,
            _ => chars.push((c, in_quotes)),
        }
    }
    // Discard leading/trailing whitespace that is not inside quotes.
    let start = chars
        .iter()
        .position(|(c, quoted)| *quoted || !c.is_whitespace())
        .unwrap_or(chars.len());
    let end = chars
        .iter()
        .rposition(|(c, quoted)| *quoted || !c.is_whitespace())
        .map(|i| i + 1)
        .unwrap_or(start);
    chars[start..end].iter().map(|(c, _)| c).collect()
}

/// `remote.<name>.url` is multi-valued in git and accumulates in read
/// order, and git fetches from the FIRST url — so the first value wins
/// here and a later url line must not move the scope to another repository
/// (review round 9, blocking).
fn push_first_wins(into: &mut Vec<(String, String)>, entries: Vec<(String, String)>) {
    for (key, value) in entries {
        if !into.iter().any(|(k, _)| k == &key) {
            into.push((key, value));
        }
    }
}

/// Last value wins for a single-valued key (`branch.<name>.remote`), as git
/// reads its config files in order and a later file overrides an earlier
/// one. Multi-valued keys (`remote.<name>.url`) use [`push_first_wins`].
fn upsert_all(into: &mut Vec<(String, String)>, entries: Vec<(String, String)>) {
    for (key, value) in entries {
        match into.iter_mut().find(|(k, _)| k == &key) {
            Some(slot) => slot.1 = value,
            None => into.push((key, value)),
        }
    }
}

/// Whether a url's host is exactly github.com — scp-like
/// (`[user@]github.com:path`) or URL form (`scheme://[user@]host[:port]/path`).
/// A local path that merely contains the text `github.com`, or a lookalike
/// host, is not GitHub and must not trigger a `gh` read (review round 2,
/// look).
fn github_host(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if let Some(at) = lower.find('@') {
        let (user, rest) = lower.split_at(at);
        if !user.contains('/') && rest.starts_with("@github.com:") {
            return true;
        }
    }
    if let Some(scheme) = lower.find("://") {
        let authority = lower[scheme + 3..].split('/').next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("");
        let host = host.split(':').next().unwrap_or("");
        return host == "github.com";
    }
    false
}

/// The owner and repository a GitHub remote url names, from any of the
/// usual spellings: `git@github.com:owner/repo.git`,
/// `https://github.com/owner/repo(.git)`, `ssh://git@github.com/owner/repo`,
/// with an optional explicit port. Anything else — a bare host, a url with
/// no path, a path deeper than owner/repo — names no verifiable scope. The
/// url itself is never echoed into a diagnostic: it can carry embedded
/// credentials (review round 2, blocking).
fn owner_repo_of(url: &str) -> Option<(String, String)> {
    if !github_host(url) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let at = lower.find("github.com")?;
    let rest = &url[at + "github.com".len()..];
    // After the host, scp-like ':' or URL '/' separates the path. Only a URL
    // form can carry an explicit port (':8443/'), and only then is an
    // all-numeric first segment a port — an all-numeric owner in an scp-like
    // or port-less URL is an owner, not a port (review round 3, look).
    let (rest, url_form) = match rest.strip_prefix(':') {
        Some(rest) => (rest, url.contains("://")),
        None => (rest.strip_prefix('/')?, false),
    };
    let rest = if url_form {
        match rest.split_once('/') {
            Some((port, path)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
                path
            }
            _ => rest,
        }
    } else {
        rest
    };
    let path = rest.strip_suffix(".git").unwrap_or(rest);
    let path = path.trim_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

/// What `gh pr list --json` answers, one entry per listed PR. The head
/// repository fields are read tolerantly (gh answers them as objects —
/// `{"login": …}` / `{"name": …}` — but a string is accepted too): a PR
/// whose head repository cannot be named is never taken for this clone's.
#[derive(Debug, Deserialize, PartialEq, Eq)]
struct GhPr {
    number: u64,
    title: String,
    state: String,
    url: String,
    #[serde(rename = "headRefName", default)]
    head_ref_name: Option<String>,
    #[serde(rename = "headRepositoryOwner", default)]
    head_repository_owner: Option<serde_json::Value>,
    #[serde(rename = "headRepository", default)]
    head_repository: Option<serde_json::Value>,
}

impl GhPr {
    /// The head repository's owner and name, as gh named them.
    fn head_owner_repo(&self) -> Option<(String, String)> {
        let owner = named(&self.head_repository_owner, "login")?;
        let repo = named(&self.head_repository, "name")?;
        Some((owner, repo))
    }

    /// Whether this PR's head repository is the clone's own GitHub remote
    /// (case-insensitive, as GitHub logins are): a fork's PR with the same
    /// branch name is never displayed as the local branch's PR (review
    /// round 1, blocking).
    fn is_this_repository(&self, owner: &str, repo: &str) -> Option<bool> {
        let (head_owner, head_repo) = self.head_owner_repo()?;
        Some(head_owner.eq_ignore_ascii_case(owner) && head_repo.eq_ignore_ascii_case(repo))
    }
}

/// A gh JSON value that is either a plain string or an object carrying the
/// named key (`{"login": …}`, `{"name": …}`).
fn named(value: &Option<serde_json::Value>, key: &str) -> Option<String> {
    match value.as_ref()? {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Object(map) => map.get(key)?.as_str().map(str::to_string),
        _ => None,
    }
}

/// The open PR of `branch` in this repository, in ONE bounded `gh` read.
/// `Ok(None)` is the empty answer — no open PR of this repository for the
/// branch, silent absence. Any failure is `Err`: the caller says unknown,
/// never a fabricated status.
fn open_pr(
    runner: &dyn CommandRunner,
    root: &Path,
    branch: &str,
    owner: &str,
    repo: &str,
) -> Result<Option<GhPr>, String> {
    open_pr_with(runner, root, branch, owner, repo, "gh")
}

/// As [`open_pr`], with the `gh` program named — so a test can put a fake
/// `gh` on the answer path and log the argv it was given.
fn open_pr_with(
    runner: &dyn CommandRunner,
    root: &Path,
    branch: &str,
    owner: &str,
    repo: &str,
    gh: &str,
) -> Result<Option<GhPr>, String> {
    // One read, scoped explicitly with `--repo github.com/owner/repo` — the
    // [HOST/]OWNER/REPO form — so a different GitHub CLI default repository
    // (GH_REPO, another remote) cannot silently hide the tracked repository's
    // open PR (review round 3, blocking), and a configured GH_HOST (a
    // GitHub Enterprise host) cannot receive the lookup meant for github.com
    // (review round 4, blocking). `--limit 100` (gh's maximum) so the
    // head-repository filter below cannot silently miss a matching PR beyond
    // gh's default 30; the bounded runner's output cap bounds the answer
    // (review round 2, look).
    let repo_scope = format!("github.com/{owner}/{repo}");
    let output = runner
        .run(
            root,
            gh,
            &[
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "open",
                "--limit",
                "100",
                "--repo",
                &repo_scope,
                "--json",
                "number,title,state,url,headRefName,headRepositoryOwner,headRepository",
            ],
        )
        .map_err(|error| one_line(&format!("gh could not be asked: {error}")))?;
    if output.status != 0 {
        return Err(one_line(&match output.stderr_lossy().trim() {
            "" => format!("gh pr list failed (exit {})", output.status),
            said => format!("gh pr list failed (exit {}): {said}", output.status),
        }));
    }
    let listed: Vec<GhPr> = serde_json::from_slice(&output.stdout)
        .map_err(|error| one_line(&format!("gh pr list answered unreadably: {error}")))?;
    // A listed PR whose head repository gh did not name cannot be verified
    // as this clone's: unknown, never displayed and never read as absence.
    if let Some(pr) = listed.iter().find(|pr| pr.head_owner_repo().is_none()) {
        return Err(one_line(&format!(
            "gh did not name the head repository of PR #{}; it cannot be verified as this clone's PR",
            pr.number
        )));
    }
    // Only a PR whose head repository is this clone's own remote answers for
    // the local branch; another contributor's fork PR with the same branch
    // name is not it (review round 1, blocking).
    Ok(listed
        .into_iter()
        .find(|pr| pr.is_this_repository(owner, repo) == Some(true)))
}

/// The open PR with what sykli says of it: one bounded
/// `sykli status --pr N --json --remote NAME` read, pinned to the same
/// remote the `gh` read was scoped to. Where sykli cannot answer, every
/// state is unknown.
fn compose(runner: &dyn CommandRunner, root: &Path, pr: GhPr, remote: &str) -> PrStatus {
    let status = match sykli_pr(runner, root, pr.number, remote) {
        Ok(record) => StatusRead::Read(record),
        Err(reason) => StatusRead::Unknown(reason),
    };
    PrStatus {
        number: pr.number,
        branch: pr.head_ref_name.unwrap_or_default(),
        title: pr.title,
        state: pr.state,
        url: pr.url,
        status,
    }
}

/// sykli's `sykli-status-pr.v1` record for PR `number`, in one bounded
/// read pinned to the remote `remote` — the same remote the `gh` read was
/// scoped to, so sykli cannot resolve the number in a different default
/// repository and display another repository's review, gate and CI against
/// this PR (review round 4, blocking). An old sykli that does not know
/// `--pr` or `--remote` fails here and reads as unknown — fail-closed,
/// never a guessed status.
fn sykli_pr(
    runner: &dyn CommandRunner,
    root: &Path,
    number: u64,
    remote: &str,
) -> Result<PrRecord, String> {
    sykli_pr_with(runner, root, number, remote, "sykli")
}

/// As [`sykli_pr`], with the `sykli` program named, so a test can answer
/// with a canned document.
fn sykli_pr_with(
    runner: &dyn CommandRunner,
    root: &Path,
    number: u64,
    remote: &str,
    sykli: &str,
) -> Result<PrRecord, String> {
    let number_text = number.to_string();
    let output = runner
        .run(
            root,
            sykli,
            &["status", "--pr", &number_text, "--json", "--remote", remote],
        )
        .map_err(|error| one_line(&format!("sykli could not be asked: {error}")))?;
    if output.status != 0 {
        return Err(one_line(&match output.stderr_lossy().trim() {
            "" => format!("sykli status --pr failed (exit {})", output.status),
            said => format!("sykli status --pr failed (exit {}): {said}", output.status),
        }));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| one_line(&format!("sykli status --pr answered unreadably: {error}")))?;
    record_from(&value, number)
}

/// Validate one `sykli-status-pr.v1` record. The policy, fail-closed:
/// - the document must parse, name the schema, and answer for the PR that
///   was asked — otherwise the whole record is unknown;
/// - the `missing` list must be present and an array of strings — the spec
///   keeps every field present, so an absent or malformed list makes the
///   record unreadable, never "nothing missing";
/// - every other part degrades on its own: a word outside the contract's
///   set is `unknown` for that part, a count that is not a number is not
///   displayed, and a `fresh` review without a valid level is `unreadable`
///   — a verdict is never displayed from a record that did not validate.
fn record_from(value: &serde_json::Value, asked_pr: u64) -> Result<PrRecord, String> {
    if value["schema"].as_str() != Some(SYKLI_PR_SCHEMA) {
        return Err(one_line(&format!(
            "unsupported schema: {}",
            value["schema"].as_str().unwrap_or("none named")
        )));
    }
    match value["pr"].as_u64() {
        Some(number) if number == asked_pr => {}
        Some(other) => {
            return Err(format!("the record answers for PR {other}, not {asked_pr}"));
        }
        None => return Err("the record names no PR".to_string()),
    }
    // The spec keeps every field present ("a missing piece is null, never
    // guessed"); `missing` is an array, always emitted. An absent list is an
    // incomplete document: unreadable, never read as "nothing missing" — an
    // incomplete record must not display a fresh verdict with no outstanding
    // requirements (review round 1, blocking).
    let missing = match value.get("missing") {
        None => return Err("the record names no missing list".to_string()),
        Some(list) => {
            let items = list
                .as_array()
                .ok_or_else(|| "the missing list is not an array".to_string())?;
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "a missing entry is not a string".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let review = &value["review"];
    let state = match review["state"].as_str() {
        Some("fresh") => ReviewState::Fresh,
        Some("stale") => ReviewState::Stale,
        Some("unreviewed") => ReviewState::Unreviewed,
        Some("unreadable") => ReviewState::Unreadable,
        // The producer (sykli src/pr.rs, `status_document`) says
        // `no-evidence` where a review note is kept on the head tree but
        // its reviewer evidence is unproven — the pre-push hook would
        // refuse it. A note is there that this view cannot read as a
        // verdict: unreadable, and the level is never displayed.
        Some("no-evidence") => ReviewState::Unreadable,
        Some("unknown") => ReviewState::Unknown,
        // A word outside the contract is unknown, never a verdict.
        _ => ReviewState::Unknown,
    };
    // A level is displayed only from a fresh review. A fresh review
    // without a valid level contradicts itself: unreadable, never fine.
    let level = match (state, review["level"].as_str()) {
        (ReviewState::Fresh, Some("fine")) => Some(Level::Fine),
        (ReviewState::Fresh, Some("look")) => Some(Level::Look),
        (ReviewState::Fresh, Some("blocking")) => Some(Level::Blocking),
        (ReviewState::Fresh, _) => {
            return Ok(PrRecord {
                head: head_of(value),
                review: ReviewRecord {
                    state: ReviewState::Unreadable,
                    level: None,
                    blocking: None,
                    look: None,
                },
                gate: gate_of(value),
                ci: ci_of(value),
                missing,
            });
        }
        _ => None,
    };
    let findings = &review["findings"];
    Ok(PrRecord {
        head: head_of(value),
        review: ReviewRecord {
            state,
            level,
            blocking: findings["blocking"].as_u64(),
            look: findings["look"].as_u64(),
        },
        gate: gate_of(value),
        ci: ci_of(value),
        missing,
    })
}

/// The record's head commit, kept only where it looks like an OID: it is
/// rendered next to the verdict, so a value that is not one is not shown.
fn head_of(value: &serde_json::Value) -> Option<String> {
    value["head"].as_str().and_then(|head| {
        (head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit())).then(|| head.to_string())
    })
}

fn gate_of(value: &serde_json::Value) -> GateState {
    match value["gate"]["state"].as_str() {
        Some("proven") => GateState::Proven,
        Some("unproven") => GateState::Unproven,
        _ => GateState::Unknown,
    }
}

fn ci_of(value: &serde_json::Value) -> CiState {
    match value["ci"]["state"].as_str() {
        Some("green") => CiState::Green,
        Some("failing") => CiState::Failing,
        Some("pending") => CiState::Pending,
        _ => CiState::Unknown,
    }
}

/// A reason said on one line, capped: it renders inside a single line of
/// the block, so no stderr flood and no newline survives into it.
fn one_line(reason: &str) -> String {
    let flattened: String = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    flattened.chars().take(200).collect()
}

/// The block's first line: the PR and its state, or the one unknown line.
/// User-controlled text is escaped here, so both renderers are safe.
pub fn headline(context: &PrContext) -> String {
    match context {
        PrContext::Unknown(reason) => {
            format!("PR state: unknown ({})", escape(reason))
        }
        PrContext::Open(status) => {
            let name = if status.branch.is_empty() {
                &status.title
            } else {
                &status.branch
            };
            format!(
                "PR #{} {} — {}",
                status.number,
                escape(name),
                escape(&status.state)
            )
        }
    }
}

/// The block's rows under the headline. Empty for the one-line unknown.
pub fn rows(context: &PrContext) -> Vec<Row> {
    let PrContext::Open(status) = context else {
        return Vec::new();
    };
    match &status.status {
        StatusRead::Unknown(reason) => vec![
            Row {
                text: "review: unknown · gate: unknown · CI: unknown".to_string(),
                tone: RowTone::Warn,
            },
            Row {
                text: format!("sykli: {}", escape(reason)),
                tone: RowTone::Dim,
            },
        ],
        StatusRead::Read(record) => {
            let mut rows = Vec::new();
            rows.push(review_row(record));
            rows.push(gate_ci_row(record));
            if !record.missing.is_empty() {
                rows.push(Row {
                    text: format!(
                        "missing: {}",
                        record
                            .missing
                            .iter()
                            .map(|word| escape(&missing_word(word)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    tone: RowTone::Warn,
                });
            }
            rows
        }
    }
}

/// The review row: the verdict only from a fresh, validated review; the
/// state word alone otherwise — a stale or unreadable review says nothing
/// of the PR as it stands.
fn review_row(record: &PrRecord) -> Row {
    let review = &record.review;
    let (text, tone) = match (review.state, review.level) {
        (ReviewState::Fresh, Some(level)) => {
            let mut text = match level {
                Level::Fine => "review: fine".to_string(),
                Level::Look => "review: look".to_string(),
                Level::Blocking => "review: BLOCKING".to_string(),
            };
            if let Some(head) = &record.head {
                text.push_str(&format!(" @ {}", &head[..head.len().min(7)]));
            }
            text.push_str(" (fresh)");
            if let Some(blocking) = review.blocking {
                text.push_str(&format!(" · {blocking} blocking"));
            }
            if let Some(look) = review.look {
                text.push_str(&format!(" · {look} look"));
            }
            let tone = if level == Level::Blocking {
                RowTone::Warn
            } else {
                RowTone::Plain
            };
            (text, tone)
        }
        (ReviewState::Fresh, None) => (
            // Unreachable from `record_from` (a fresh review without a
            // level reads as unreadable there), kept total all the same.
            "review: unreadable".to_string(),
            RowTone::Warn,
        ),
        (ReviewState::Stale, _) => ("review: stale".to_string(), RowTone::Plain),
        (ReviewState::Unreviewed, _) => ("review: unreviewed".to_string(), RowTone::Plain),
        (ReviewState::Unreadable, _) => ("review: unreadable".to_string(), RowTone::Warn),
        (ReviewState::Unknown, _) => ("review: unknown".to_string(), RowTone::Warn),
    };
    Row { text, tone }
}

/// The gate and CI row, one line: `gate: proven · CI: green`.
fn gate_ci_row(record: &PrRecord) -> Row {
    let gate = match record.gate {
        GateState::Proven => "proven",
        GateState::Unproven => "unproven",
        GateState::Unknown => "unknown",
    };
    let (ci, ci_tone) = match record.ci {
        CiState::Green => ("green", RowTone::Plain),
        CiState::Failing => ("FAILING", RowTone::Warn),
        CiState::Pending => ("pending", RowTone::Plain),
        CiState::Unknown => ("unknown", RowTone::Warn),
    };
    let tone = if record.gate == GateState::Unknown {
        RowTone::Warn
    } else {
        ci_tone
    };
    Row {
        text: format!("gate: {gate} · CI: {ci}"),
        tone,
    }
}

/// A `missing` word as the block says it. The words are sykli's; the one
/// the landing gate waits on is said as the wait it is.
fn missing_word(word: &str) -> String {
    match word {
        "owner-word" => "owner word to merge".to_string(),
        other => other.to_string(),
    }
}

fn escape(text: &str) -> String {
    crate::path_codec::escape_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::CommandOutput;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io;
    use std::path::PathBuf;

    /// A runner that answers from a script: what each program was asked,
    /// and the answer canned for it. Records every argv, so a test can pin
    /// the exact read the code makes. Answers are kept cloneable — an
    /// `io::Error` is not — as the kind and message to rebuild one from.
    struct FakeRunner {
        answers: HashMap<String, Result<CommandOutput, (io::ErrorKind, String)>>,
        asked: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            Self {
                answers: HashMap::new(),
                asked: RefCell::new(Vec::new()),
            }
        }

        fn answering(mut self, program: &str, status: i32, stdout: &str, stderr: &str) -> Self {
            self.answers.insert(
                program.to_string(),
                Ok(CommandOutput {
                    status,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: stderr.as_bytes().to_vec(),
                }),
            );
            self
        }

        fn failing(mut self, program: &str, kind: io::ErrorKind, message: &str) -> Self {
            self.answers
                .insert(program.to_string(), Err((kind, message.to_string())));
            self
        }

        fn asked_of(&self, program: &str) -> Vec<Vec<String>> {
            self.asked
                .borrow()
                .iter()
                .filter(|(name, _)| name == program)
                .map(|(_, args)| args.clone())
                .collect()
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, _cwd: &Path, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
            self.asked.borrow_mut().push((
                program.to_string(),
                args.iter().map(|arg| arg.to_string()).collect(),
            ));
            match self.answers.get(program) {
                Some(Ok(output)) => Ok(output.clone()),
                Some(Err((kind, message))) => Err(io::Error::new(*kind, message.clone())),
                None => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the program was not found",
                )),
            }
        }
    }

    /// The clone's GitHub remote, as the tests' config files name it.
    const OWNER: &str = "false-systems";
    const REPO: &str = "toimija";

    /// The open-PR answer of the fake `gh`: PR 332 on `fix/330-followup-bounds`,
    /// head repository this clone's own (gh answers the repository fields as
    /// objects, as the real wire format does).
    const PR_JSON: &str = r#"[{"number":332,"title":"follow-up bounds","state":"open","url":"https://example.invalid/pr/332","headRefName":"fix/330-followup-bounds","headRepositoryOwner":{"login":"false-systems"},"headRepository":{"name":"toimija"}}]"#;

    /// A valid record in the `sykli-status-pr.v1` shape, with the parts a
    /// test overrides written as format placeholders.
    fn record_json(review_state: &str, level: &str, gate: &str, ci: &str, missing: &str) -> String {
        format!(
            r#"{{"schema":"sykli-status-pr.v1","pr":332,"head":"2b21aad4601c3ab24ea0e43f346890f49455d315","base":"aaaa","head_tree":"bbbb","review":{{"state":"{review_state}","level":{level},"findings":{{"blocking":0,"look":2}},"note_tree":"cccc","at":1}},"gate":{{"state":"{gate}","receipt":"rcpt_1"}},"ci":{{"state":"{ci}"}},"missing":{missing}}}"#
        )
    }

    fn open_context(runner: &FakeRunner) -> PrContext {
        let pr = open_pr(
            runner,
            Path::new("/repo"),
            "fix/330-followup-bounds",
            OWNER,
            REPO,
        )
        .expect("gh answered")
        .expect("an open PR");
        PrContext::Open(compose(runner, Path::new("/repo"), pr, "origin"))
    }

    #[test]
    fn gh_is_asked_once_with_the_bounded_reads_argv() {
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        let pr = open_pr(
            &runner,
            Path::new("/repo"),
            "fix/330-followup-bounds",
            OWNER,
            REPO,
        )
        .expect("gh answered")
        .expect("an open PR");
        assert_eq!(pr.number, 332);
        assert_eq!(pr.head_ref_name.as_deref(), Some("fix/330-followup-bounds"));
        assert_eq!(
            runner.asked_of("gh"),
            vec![vec![
                "pr".to_string(),
                "list".to_string(),
                "--head".to_string(),
                "fix/330-followup-bounds".to_string(),
                "--state".to_string(),
                "open".to_string(),
                "--limit".to_string(),
                "100".to_string(),
                "--repo".to_string(),
                "github.com/false-systems/toimija".to_string(),
                "--json".to_string(),
                "number,title,state,url,headRefName,headRepositoryOwner,headRepository".to_string(),
            ]]
        );
    }

    #[test]
    fn a_fork_pr_with_the_same_branch_name_is_not_this_branches_pr() {
        // Another contributor's fork opened a PR from a branch with the same
        // name: it must not be displayed as the local branch's PR (review
        // round 1, blocking).
        let fork = r#"[{"number":999,"title":"fork work","state":"open","url":"https://example.invalid/pr/999","headRefName":"fix/330-followup-bounds","headRepositoryOwner":{"login":"someone-else"},"headRepository":{"name":"toimija"}}]"#;
        let runner = FakeRunner::new().answering("gh", 0, fork, "");
        assert_eq!(
            open_pr(
                &runner,
                Path::new("/repo"),
                "fix/330-followup-bounds",
                OWNER,
                REPO
            )
            .expect("gh answered"),
            None,
            "a fork's PR is silent absence for this clone, not a status"
        );
        // Both listed: the fork first, this clone's PR second — the filter
        // picks the verified one, not the first.
        let both = format!(
            "{}, {}",
            &fork[1..fork.len() - 1],
            &PR_JSON[1..PR_JSON.len() - 1]
        );
        let both = format!("[{both}]");
        let runner = FakeRunner::new().answering("gh", 0, &both, "");
        let pr = open_pr(
            &runner,
            Path::new("/repo"),
            "fix/330-followup-bounds",
            OWNER,
            REPO,
        )
        .expect("gh answered")
        .expect("this clone's PR is found");
        assert_eq!(pr.number, 332);
        // A listed PR whose head repository gh did not name cannot be
        // verified: unknown, never displayed and never read as absence.
        let unnamed = r#"[{"number":7,"title":"mystery","state":"open","url":"https://example.invalid/pr/7","headRefName":"fix/330-followup-bounds"}]"#;
        let runner = FakeRunner::new().answering("gh", 0, unnamed, "");
        let reason = open_pr(
            &runner,
            Path::new("/repo"),
            "fix/330-followup-bounds",
            OWNER,
            REPO,
        )
        .unwrap_err();
        assert!(reason.contains("cannot be verified"), "{reason}");
        // Case-insensitive owner and repository, as GitHub logins are.
        let upper = PR_JSON
            .replace("false-systems", "False-Systems")
            .replace("\"toimija\"", "\"Toimija\"");
        let runner = FakeRunner::new().answering("gh", 0, &upper, "");
        assert!(
            open_pr(
                &runner,
                Path::new("/repo"),
                "fix/330-followup-bounds",
                OWNER,
                REPO
            )
            .expect("gh answered")
            .is_some()
        );
    }

    #[test]
    fn an_empty_gh_answer_is_absence_and_a_bad_answer_is_unknown() {
        let runner = FakeRunner::new().answering("gh", 0, "[]", "");
        assert_eq!(
            open_pr(&runner, Path::new("/repo"), "work", OWNER, REPO).expect("gh answered"),
            None
        );
        // Malformed JSON: unreadable, never an empty list.
        let runner = FakeRunner::new().answering("gh", 0, "not json", "");
        assert!(open_pr(&runner, Path::new("/repo"), "work", OWNER, REPO).is_err());
        // A non-array answer is not an empty list either.
        let runner = FakeRunner::new().answering("gh", 0, r#"{"number":1}"#, "");
        assert!(open_pr(&runner, Path::new("/repo"), "work", OWNER, REPO).is_err());
        // gh failing says why, on one line.
        let runner = FakeRunner::new().answering("gh", 1, "", "nope\nsecond line\n");
        let reason = open_pr(&runner, Path::new("/repo"), "work", OWNER, REPO).unwrap_err();
        assert!(!reason.contains('\n'), "{reason}");
        assert!(reason.contains("exit 1"), "{reason}");
        assert!(reason.contains("nope second line"), "{reason}");
        // gh not installed is unknown, not absence.
        let runner =
            FakeRunner::new().failing("gh", io::ErrorKind::NotFound, "the program was not found");
        assert!(open_pr(&runner, Path::new("/repo"), "work", OWNER, REPO).is_err());
    }

    #[test]
    fn sykli_is_asked_once_for_the_pr_that_was_found() {
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            0,
            &record_json("fresh", r#""fine""#, "proven", "green", r#"["owner-word"]"#),
            "",
        );
        let context = open_context(&runner);
        assert_eq!(
            runner.asked_of("sykli"),
            vec![vec![
                "status".to_string(),
                "--pr".to_string(),
                "332".to_string(),
                "--json".to_string(),
                "--remote".to_string(),
                "origin".to_string()
            ]]
        );
        let PrContext::Open(status) = context else {
            panic!("an open PR composes");
        };
        let StatusRead::Read(record) = status.status else {
            panic!("the record validates");
        };
        assert_eq!(record.review.state, ReviewState::Fresh);
        assert_eq!(record.review.level, Some(Level::Fine));
        assert_eq!(record.review.blocking, Some(0));
        assert_eq!(record.review.look, Some(2));
        assert_eq!(record.gate, GateState::Proven);
        assert_eq!(record.ci, CiState::Green);
        assert_eq!(record.missing, vec!["owner-word".to_string()]);
        assert_eq!(
            record.head.as_deref(),
            Some("2b21aad4601c3ab24ea0e43f346890f49455d315")
        );
    }

    #[test]
    fn a_record_that_does_not_validate_is_unknown_never_a_verdict() {
        let answers = [
            ("not json", "unparseable"),
            (
                r#"{"schema":"sykli-status-pr.v99","pr":332}"#,
                "wrong schema",
            ),
            (r#"{"schema":"sykli-status-pr.v1","pr":999}"#, "another PR"),
            (r#"{"schema":"sykli-status-pr.v1"}"#, "no PR named"),
            (
                &record_json("fresh", r#""fine""#, "proven", "green", "42"),
                "missing not an array",
            ),
            (
                &record_json("fresh", r#""fine""#, "proven", "green", r#"[1]"#),
                "missing entry not a string",
            ),
        ];
        for (answer, what) in answers {
            let runner = FakeRunner::new()
                .answering("gh", 0, PR_JSON, "")
                .answering("sykli", 0, answer, "");
            let PrContext::Open(status) = open_context(&runner) else {
                panic!("{what}: an open PR composes");
            };
            assert!(
                matches!(status.status, StatusRead::Unknown(_)),
                "{what}: a record that does not validate is unknown, never a verdict"
            );
            // And the block says unknown, never fine.
            let context = PrContext::Open(status);
            let said = headline(&context);
            let block = rows(&context);
            assert!(!said.contains("fine"), "{what}: {said}");
            assert!(
                block.iter().all(|row| !row.text.contains("fine")),
                "{what}: {block:?}"
            );
        }
        // An absent `missing` list is an incomplete document: unreadable,
        // never "nothing missing" beside a fresh verdict (review round 1,
        // blocking). The spec keeps every field present.
        let mut value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        value.as_object_mut().unwrap().remove("missing");
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            0,
            &value.to_string(),
            "",
        );
        let PrContext::Open(status) = open_context(&runner) else {
            panic!("composes");
        };
        assert!(
            matches!(status.status, StatusRead::Unknown(_)),
            "an absent missing list is unknown, never an empty one"
        );
        // sykli failing or absent is unknown too.
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            1,
            "",
            "unknown flag --pr",
        );
        let PrContext::Open(status) = open_context(&runner) else {
            panic!("composes");
        };
        assert!(matches!(status.status, StatusRead::Unknown(_)));
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        let PrContext::Open(status) = open_context(&runner) else {
            panic!("composes");
        };
        assert!(matches!(status.status, StatusRead::Unknown(_)));
    }

    #[test]
    fn review_states_and_words_outside_the_contract_read_fail_closed() {
        // Each state word, and what the block says of it.
        let cases: [(&str, &str, ReviewState, Option<Level>); 7] = [
            ("fresh", r#""fine""#, ReviewState::Fresh, Some(Level::Fine)),
            ("fresh", r#""look""#, ReviewState::Fresh, Some(Level::Look)),
            (
                "fresh",
                r#""blocking""#,
                ReviewState::Fresh,
                Some(Level::Blocking),
            ),
            ("stale", r#""fine""#, ReviewState::Stale, None),
            ("unreviewed", "null", ReviewState::Unreviewed, None),
            ("unreadable", "null", ReviewState::Unreadable, None),
            ("unknown", "null", ReviewState::Unknown, None),
        ];
        for (state, level, expected_state, expected_level) in cases {
            let value: serde_json::Value =
                serde_json::from_str(&record_json(state, level, "proven", "green", "[]")).unwrap();
            let record = record_from(&value, 332).expect("the record parses");
            assert_eq!(record.review.state, expected_state, "state {state}");
            assert_eq!(
                record.review.level, expected_level,
                "state {state} level {level}"
            );
        }
        // A word outside the contract is unknown for that part.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "approved",
            r#""fine""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Unknown);
        assert_eq!(record.review.level, None);
        // `no-evidence` — the producer's word (sykli src/pr.rs
        // `status_document`) for a review kept on the head tree whose
        // reviewer evidence is unproven — reads as unreadable, and its
        // level is never displayed.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "no-evidence",
            r#""blocking""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Unreadable);
        assert_eq!(record.review.level, None);
        // A fresh review without a valid level contradicts itself:
        // unreadable, never fine.
        for level in ["null", r#""excellent""#, "42"] {
            let value: serde_json::Value =
                serde_json::from_str(&record_json("fresh", level, "proven", "green", "[]"))
                    .unwrap();
            let record = record_from(&value, 332).expect("parses");
            assert_eq!(
                record.review.state,
                ReviewState::Unreadable,
                "level {level}"
            );
            assert_eq!(record.review.level, None);
        }
        // A level beside a stale review is not displayed.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "stale",
            r#""blocking""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Stale);
        assert_eq!(record.review.level, None);
        // Gate and CI words outside the contract are unknown.
        let value: serde_json::Value =
            serde_json::from_str(&record_json("unreviewed", "null", "passed", "red", "[]"))
                .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.gate, GateState::Unknown);
        assert_eq!(record.ci, CiState::Unknown);
        // Counts that are not numbers are not displayed, never read as zero.
        let mut value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        value["review"]["findings"]["blocking"] = serde_json::Value::from("many");
        value["review"]["findings"]
            .as_object_mut()
            .unwrap()
            .remove("look");
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.blocking, None);
        assert_eq!(record.review.look, None);
        // A head that is not an OID is not rendered beside the verdict.
        let mut value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        value["head"] = serde_json::Value::from("not-an-oid");
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.head, None);
    }

    #[test]
    fn the_block_renders_each_state_tersely() {
        let runner = |sykli_answer: &str| {
            FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
                "sykli",
                0,
                sykli_answer,
                "",
            )
        };
        // The fresh, fine, proven, green record with the owner word missing.
        let context = open_context(&runner(&record_json(
            "fresh",
            r#""fine""#,
            "proven",
            "green",
            r#"["owner-word"]"#,
        )));
        assert_eq!(headline(&context), "PR #332 fix/330-followup-bounds — open");
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "review: fine @ 2b21aad (fresh) · 0 blocking · 2 look",
                "gate: proven · CI: green",
                "missing: owner word to merge",
            ]
        );
        // Blocking and failing are said loudly.
        let context = open_context(&runner(&record_json(
            "fresh",
            r#""blocking""#,
            "unproven",
            "failing",
            r#"["re-review","gate","ci"]"#,
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "review: BLOCKING @ 2b21aad (fresh) · 0 blocking · 2 look",
                "gate: unproven · CI: FAILING",
                "missing: re-review, gate, ci",
            ]
        );
        assert_eq!(rows(&context)[0].tone, RowTone::Warn);
        // A stale review shows no verdict; an unreviewed PR says so.
        let context = open_context(&runner(&record_json(
            "stale",
            r#""fine""#,
            "proven",
            "pending",
            "[]",
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, vec!["review: stale", "gate: proven · CI: pending"]);
        let context = open_context(&runner(&record_json(
            "unreviewed",
            "null",
            "unknown",
            "unknown",
            "[]",
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["review: unreviewed", "gate: unknown · CI: unknown"]
        );
        // sykli unreadable: every state unknown, the reason said.
        let context = open_context(&runner("not json"));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts[0], "review: unknown · gate: unknown · CI: unknown");
        assert!(texts[1].starts_with("sykli: "), "{texts:?}");
        // gh unreadable: one line, and no rows.
        let context = PrContext::Unknown("gh could not be asked: the program was not found".into());
        assert_eq!(
            headline(&context),
            "PR state: unknown (gh could not be asked: the program was not found)"
        );
        assert!(rows(&context).is_empty());
    }

    #[test]
    fn the_github_remote_gate_reads_only_remote_sections() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let config = git_dir.join("config");
        // No config at all: no remote is named anywhere.
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::None
        ));
        // A local-path remote is not a GitHub remote.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = /Users/yair/projects/toimija\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::None
        ));
        // Both GitHub spellings are named, with owner and repository parsed.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, owner, repo } => {
                assert_eq!(name, "origin");
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija")
                )
            }
            other => panic!("expected Named, got {other:?}"),
        }
        std::fs::write(
            &config,
            "[remote \"upstream\"]\n\turl = https://github.com/false-systems/toimija\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::Named { .. }
        ));
        // A github.com url OUTSIDE a [remote] section — a submodule, an
        // insteadOf base — does not trigger the gate (review round 1, look).
        std::fs::write(
            &config,
            "[submodule \"vendor/x\"]\n\turl = https://github.com/other/x\n\
             [url \"https://github.com/\"]\n\tinsteadOf = gh:\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::None
        ));
        // A GitHub remote whose url names no owner/repository is unknown,
        // not absent and not a reason to ask gh.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = https://github.com/\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::Unknown(_)
        ));
        // A linked worktree: the shared config lives in the common dir.
        let common = temp.path().join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(
            common.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::write(&config, "[core]\n\trepositoryformatversion = 0\n").unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), Some(&common), "work"),
            GitHubRemote::Named { .. }
        ));
        // A config that cannot be read is unknown — and no gh read is made
        // for it (review round 1, look): a directory where the config file
        // should be cannot be read as one.
        let broken = temp.path().join("broken");
        std::fs::create_dir_all(broken.join("config")).unwrap();
        assert!(matches!(
            github_remote(Some(&broken), None, "work"),
            GitHubRemote::Unknown(_)
        ));
        // owner_repo_of parses the usual spellings and refuses the rest.
        assert_eq!(
            owner_repo_of("git@github.com:false-systems/toimija.git"),
            Some(("false-systems".to_string(), "toimija".to_string()))
        );
        assert_eq!(
            owner_repo_of("https://github.com/false-systems/toimija"),
            Some(("false-systems".to_string(), "toimija".to_string()))
        );
        assert_eq!(
            owner_repo_of("ssh://git@github.com/false-systems/toimija.git"),
            Some(("false-systems".to_string(), "toimija".to_string()))
        );
        assert_eq!(owner_repo_of("https://github.com/"), None);
        assert_eq!(owner_repo_of("https://example.com/a/b"), None);
        assert_eq!(owner_repo_of("/srv/git/toimija"), None);
        assert_eq!(
            owner_repo_of("https://github.com/a/b/c"),
            None,
            "a path deeper than owner/repo names no verifiable scope"
        );
    }

    #[test]
    fn the_scope_remote_is_the_branches_own_not_the_first_in_config() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let config = git_dir.join("config");
        // Multi-remote clone: a fork remote first in config order, the real
        // remote second, and the branch tracking the real one. The scope is
        // the branch's remote, not the first GitHub remote in the file
        // (review round 2, blocking).
        std::fs::write(
            &config,
            "[remote \"fork\"]\n\turl = git@github.com:someone-else/toimija.git\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n\
             [branch \"work\"]\n\tremote = origin\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, owner, repo } => {
                assert_eq!(name, "origin");
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija")
                )
            }
            other => panic!("expected the branch's remote, got {other:?}"),
        }
        // A branch tracking the fork is scoped to the fork.
        std::fs::write(
            &config,
            "[remote \"fork\"]\n\turl = git@github.com:someone-else/toimija.git\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n\
             [branch \"work\"]\n\tremote = fork\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, .. } => assert_eq!(owner, "someone-else"),
            other => panic!("expected the fork scope, got {other:?}"),
        }
        // No branch remote configured: origin wins over config order.
        std::fs::write(
            &config,
            "[remote \"fork\"]\n\turl = git@github.com:someone-else/toimija.git\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, .. } => assert_eq!(owner, "false-systems"),
            other => panic!("expected origin, got {other:?}"),
        }
        // The branch's remote is observed not to be GitHub: absence, and no
        // fall-through to another remote's GitHub url.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n\
             [remote \"local\"]\n\turl = /srv/git/toimija\n\
             [branch \"work\"]\n\tremote = local\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::None
        ));
    }

    #[test]
    fn the_worktree_config_is_honored_and_any_unreadable_config_blocks_the_ask() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let config = git_dir.join("config");

        // extensions.worktreeConfig set: git reads config.worktree after the
        // config files and its values override — the scope follows it
        // (review round 8, blocking: ignoring config.worktree could scope
        // the lookup to the wrong repository).
        std::fs::write(
            &config,
            "[extensions]\n\tworktreeConfig = true\n\
             [remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [remote \"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::write(
            git_dir.join("config.worktree"),
            "[branch \"work\"]\n\tremote = upstream\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, owner, repo } => {
                assert_eq!(name, "upstream");
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija")
                );
            }
            other => panic!("expected the config.worktree scope, got {other:?}"),
        }
        // Without the extension git ignores config.worktree, and so does
        // this read: the branch remote written there must not leak in.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, .. } => assert_eq!(name, "origin"),
            other => panic!("expected origin, got {other:?}"),
        }
        // A readable GitHub remote beside an UNREADABLE config file is still
        // unknown — no gh read is made while any config file cannot be read
        // (review round 8, blocking): a directory where the config file
        // should be cannot be read as one.
        let common = temp.path().join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(
            common.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        let broken = temp.path().join("broken");
        std::fs::create_dir_all(broken.join("config")).unwrap();
        assert!(matches!(
            github_remote(Some(&broken), Some(&common), "work"),
            GitHubRemote::Unknown(_)
        ));
        // The same when config.worktree itself cannot be read while the
        // extension is set.
        std::fs::write(
            &config,
            "[extensions]\n\tworktreeConfig = true\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::remove_file(git_dir.join("config.worktree")).unwrap();
        std::fs::create_dir_all(git_dir.join("config.worktree")).unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::Unknown(_)
        ));
    }

    #[test]
    fn git_config_syntax_is_read_as_git_reads_it() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let config = git_dir.join("config");

        // remote.<name>.url is multi-valued and git fetches from the FIRST
        // url: a second url line must not move the scope to another
        // repository (review round 9, blocking).
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n\turl = git@github.com:someone-else/other.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, repo, .. } => {
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija")
                )
            }
            other => panic!("expected the first url, got {other:?}"),
        }
        // An inline comment does not change a value: `worktreeConfig = true
        // # enabled` still enables the extension (review round 9, blocking).
        std::fs::write(
            &config,
            "[extensions]\n\tworktreeConfig = true # enabled\n\
             [remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [remote \"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::write(
            git_dir.join("config.worktree"),
            "[branch \"work\"]\n\tremote = upstream\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, .. } => assert_eq!(name, "upstream"),
            other => panic!("expected the config.worktree scope, got {other:?}"),
        }
        // A bare key is boolean true in git: a bare `worktreeConfig`
        // enables the extension all the same (review round 9, blocking).
        std::fs::write(
            &config,
            "[extensions]\n\tworktreeConfig\n\
             [remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [remote \"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, .. } => assert_eq!(name, "upstream"),
            other => panic!("expected the config.worktree scope, got {other:?}"),
        }
        // Quoted values are unquoted as git reads them.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = \"git@github.com:false-systems/toimija.git\"\n",
        )
        .unwrap();
        std::fs::remove_file(git_dir.join("config.worktree")).unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, repo, .. } => {
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija")
                )
            }
            other => panic!("expected the quoted url parsed, got {other:?}"),
        }
        // A comment line inside a remote section adds no url.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\t# url = git@github.com:someone-else/other.git\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, .. } => assert_eq!(owner, "false-systems"),
            other => panic!("expected the comment ignored, got {other:?}"),
        }
        // A section header may carry a trailing comment: `[extensions] #
        // note` is still the extensions section (review round 10, blocking).
        std::fs::write(
            &config,
            "[extensions] # per-worktree settings\n\tworktreeConfig = true\n\
             [remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [remote \"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::write(
            git_dir.join("config.worktree"),
            "[branch \"work\"]\n\tremote = upstream\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, .. } => assert_eq!(name, "upstream"),
            other => panic!("expected the commented section honored, got {other:?}"),
        }
        // Quoted and unquoted parts of a value concatenate as git reads
        // them (review round 10, look).
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = \"https://github.com/false-systems/toimija\"-private.git\n",
        )
        .unwrap();
        std::fs::remove_file(git_dir.join("config.worktree")).unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { owner, repo, .. } => {
                assert_eq!(
                    (owner.as_str(), repo.as_str()),
                    ("false-systems", "toimija-private")
                )
            }
            other => panic!("expected the concatenated value, got {other:?}"),
        }
        // Section keywords are case-insensitive in git — `[Branch "work"]`
        // is the branch section, `[Remote "upstream"]` a remote — while the
        // quoted names stay case-sensitive (review round 11, look).
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [Remote \"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n\
             [Branch \"work\"]\n\tremote = upstream\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, owner, .. } => {
                assert_eq!(name, "upstream");
                assert_eq!(owner, "false-systems");
            }
            other => panic!("expected the case-insensitive sections, got {other:?}"),
        }
        // An include section names a config file this read does not follow:
        // the scope is unverifiable, unknown WITHOUT asking gh (review
        // round 11, class sweep of the unreadable-config rule).
        std::fs::write(
            &config,
            "[include]\n\tpath = /tmp/elsewhere.config\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Unknown(why) => {
                assert!(!why.contains("/tmp/elsewhere.config"), "path echoed: {why}")
            }
            other => panic!("expected unknown for the include, got {other:?}"),
        }
        // An includeIf section is the same class, whatever its condition.
        std::fs::write(
            &config,
            "[includeIf \"gitdir:~/work/\"]\n\tpath = /tmp/elsewhere.config\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::Unknown(_)
        ));
        // Any whitespace separates a section keyword from its quoted name,
        // not just a space — a tab-separated header must parse the same
        // (review round 12, look): the branch still selects the tracked
        // remote…
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:someone-else/other.git\n\
             [Remote\t\"upstream\"]\n\turl = git@github.com:false-systems/toimija.git\n\
             [Branch\t\"work\"]\n\tremote = upstream\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Named { name, owner, .. } => {
                assert_eq!(name, "upstream");
                assert_eq!(owner, "false-systems");
            }
            other => panic!("expected the tab-separated sections, got {other:?}"),
        }
        // …and a tab-separated includeIf must not bypass the unknown
        // guarantee.
        std::fs::write(
            &config,
            "[includeIf\t\"gitdir:~/work/\"]\n\tpath = /tmp/elsewhere.config\n\
             [remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        assert!(matches!(
            github_remote(Some(&git_dir), None, "work"),
            GitHubRemote::Unknown(_)
        ));
    }

    #[test]
    fn an_empty_missing_list_is_still_serialized() {
        // Review round 8, blocking: the packet keeps "missing": [] so a
        // confirmed nothing-missing stays distinguishable from an
        // incomplete record downstream.
        let value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        let record = record_from(&value, 332).expect("the record parses");
        assert!(record.missing.is_empty());
        let serialized = serde_json::to_value(&record).unwrap();
        assert_eq!(serialized["missing"], serde_json::json!([]));
    }

    #[test]
    fn urls_are_parsed_exactly_and_never_echoed_into_diagnostics() {
        // A local path that merely contains the text github.com is not a
        // GitHub remote (review round 2, look).
        assert!(!github_host("/srv/mirrors/github.com/owner/repo.git"));
        assert!(!github_host("https://github.com.evil.com/owner/repo"));
        assert!(github_host("git@github.com:owner/repo.git"));
        assert!(github_host("https://github.com/owner/repo"));
        assert!(github_host("https://user:token@github.com/owner/repo"));
        // An explicit port is parsed, not mistaken for the owner.
        assert_eq!(
            owner_repo_of("https://github.com:8443/false-systems/toimija"),
            Some(("false-systems".to_string(), "toimija".to_string()))
        );
        assert_eq!(
            owner_repo_of("ssh://git@github.com:22/false-systems/toimija.git"),
            Some(("false-systems".to_string(), "toimija".to_string()))
        );
        // An all-numeric owner is an owner, not a port — in URL form without
        // a port and in scp-like form alike (review round 3, look).
        assert_eq!(
            owner_repo_of("https://github.com/12345/repo.git"),
            Some(("12345".to_string(), "repo".to_string()))
        );
        assert_eq!(
            owner_repo_of("git@github.com:12345/repo.git"),
            Some(("12345".to_string(), "repo".to_string()))
        );
        // A url with embedded credentials parses, but the diagnostic for an
        // unparseable GitHub url never echoes the raw url — it can carry
        // credentials into the packet and the pane (review round 2,
        // blocking).
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = https://user:secret-token@github.com/\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Unknown(why) => {
                assert!(!why.contains("secret-token"), "credential leaked: {why}");
                assert!(!why.contains("https://"), "raw url echoed: {why}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
        // A branch's configured remote value can itself be a url with
        // credentials; the diagnostic for a remote with no matching section
        // never echoes it either (review round 3, blocking).
        std::fs::write(
            git_dir.join("config"),
            "[branch \"work\"]\n\tremote = https://user:branch-secret@github.com/x/y\n",
        )
        .unwrap();
        match github_remote(Some(&git_dir), None, "work") {
            GitHubRemote::Unknown(why) => {
                assert!(!why.contains("branch-secret"), "credential leaked: {why}");
                assert!(!why.contains("https://"), "raw url echoed: {why}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn no_github_remote_means_no_gh_ask_at_all() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = /srv/git/toimija\n",
        )
        .unwrap();
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        // Silent absence: no block, and gh was never started — the read
        // that could hit the network never happens where no GitHub exists.
        assert_eq!(
            for_branch(&runner, temp.path(), Some(&git_dir), None, "work"),
            None
        );
        assert!(runner.asked_of("gh").is_empty());
        // Detached HEAD: no branch name, nothing to ask about.
        assert_eq!(context(&runner, &worktree_at(temp.path()), None), None);
        assert!(runner.asked_of("gh").is_empty());
        // An unreadable config says unknown WITHOUT asking gh (review
        // round 1, look): the read whose scope cannot be verified is not
        // made, and the absence is not assumed either.
        let broken = temp.path().join("broken");
        std::fs::create_dir_all(broken.join("config")).unwrap();
        let found = for_branch(&runner, temp.path(), Some(&broken), None, "work")
            .expect("an unreadable config says unknown");
        assert!(matches!(found, PrContext::Unknown(_)));
        assert!(
            runner.asked_of("gh").is_empty(),
            "no gh read is made when the config cannot be read"
        );
    }

    fn worktree_at(root: &Path) -> Worktree {
        Worktree {
            root: root.to_path_buf(),
            git_dir: Some(PathBuf::from(".git")),
            absolute_git_dir: Some(root.join(".git")),
            common_dir: Some(root.join(".git")),
            shallow: Some(false),
        }
    }

    #[test]
    fn an_open_pr_with_no_remote_gate_answer_composes_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            0,
            &record_json("fresh", r#""fine""#, "proven", "green", r#"["owner-word"]"#),
            "",
        );
        let found = for_branch(
            &runner,
            temp.path(),
            Some(&git_dir),
            None,
            "fix/330-followup-bounds",
        )
        .expect("a GitHub remote is named");
        assert!(matches!(found, PrContext::Open(_)));
        assert_eq!(runner.asked_of("gh").len(), 1);
        assert_eq!(runner.asked_of("sykli").len(), 1);
        // No open PR: silent absence, and sykli is never asked.
        let runner = FakeRunner::new().answering("gh", 0, "[]", "");
        assert_eq!(
            for_branch(&runner, temp.path(), Some(&git_dir), None, "work"),
            None
        );
        assert!(runner.asked_of("sykli").is_empty());
        // gh unknown: the one unknown line, and sykli never asked.
        let runner = FakeRunner::new().answering("gh", 1, "", "auth required");
        let found = for_branch(&runner, temp.path(), Some(&git_dir), None, "work")
            .expect("gh was asked and failed");
        assert!(matches!(found, PrContext::Unknown(_)));
        assert!(runner.asked_of("sykli").is_empty());
    }

    /// WP-13: a `gh` call that hangs is killed at the bound and the block
    /// degrades to unknown — enter never waits on it unboundedly. This goes
    /// through the real [`crate::command::BoundedCommandRunner`] with its
    /// ratified deadline, so it takes about that long (10s) by design.
    #[cfg(unix)]
    #[test]
    fn a_gh_call_that_hangs_is_killed_and_the_block_says_unknown() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        let gh = temp.path().join("gh");
        std::fs::write(&gh, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        let answer = open_pr_with(
            &crate::command::BoundedCommandRunner,
            temp.path(),
            "work",
            OWNER,
            REPO,
            gh.to_str().unwrap(),
        );
        let reason = answer.unwrap_err();
        assert!(
            reason.contains("did not answer within"),
            "the bound says why: {reason}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "a killed child is reaped, not joined forever: {:?}",
            started.elapsed()
        );
        // And the mapping end to end: a read that fails at the bound says
        // unknown, never a hang, never a fabricated status.
        let runner = FakeRunner::new().failing(
            "gh",
            io::ErrorKind::Other,
            "the tool did not answer within 10s",
        );
        let found = for_branch(&runner, temp.path(), Some(&git_dir), None, "work")
            .expect("gh was asked and failed");
        let PrContext::Unknown(reason) = found else {
            panic!("a failed read says unknown");
        };
        assert!(reason.contains("did not answer within"), "{reason}");
        assert_eq!(
            headline(&PrContext::Unknown(reason.clone())),
            format!("PR state: unknown ({reason})")
        );
    }
}
