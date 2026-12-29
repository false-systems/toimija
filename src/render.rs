use std::fmt::Write;

use crate::context::{ChangedSurfaceSource, ContextPacket, GitOperation};
use crate::git::{ChangeStatus, ChangedFile};
use crate::repo::RepoKind;
use crate::validate::{ValidationPlan, ValidationSource};
use crate::work::utc_minute;

/// Hint for identity fields (`role`, `not`) that come from `.toimija/repo.yaml`,
/// never from Git. When empty they are *unset* (user-fillable), not
/// *unavailable* (underivable), so they point at the file to edit instead of
/// silently degrading the packet.
const UNSET_HINT: &str = "(unset — add to .toimija/repo.yaml)";
const MAX_LIST_SHOWN: usize = 25;

/// Text a person or an agent declared (a name, role, intent, scope path,
/// handover field), made safe for one line of this packet: control characters
/// stay visible as escapes (`\n`, `\u{1b}`) instead of forging lines or
/// acting on the terminal, and nothing is silently dropped. Legitimate text
/// passes through unchanged.
fn escape(text: &str) -> String {
    crate::path_codec::escape_text(text)
}

/// A top-level section heading. A blank line precedes every `##` so sections
/// are visually separated; this is the single place that rule lives.
fn write_h2(output: &mut String, title: &str) {
    writeln!(output, "\n## {title}").unwrap();
}

/// The "Last handover" section: when it was written and on what branch and
/// HEAD, so the reader can see how far the work has moved since, then each
/// field the agent left.
fn write_handover(output: &mut String, handover: &crate::work::Handover) {
    write_h2(output, "Last handover");
    let at = match (&handover.branch, &handover.head) {
        (Some(branch), Some(head)) => {
            format!(" on {} at {}", escape(branch), escape(short_oid(head)))
        }
        (Some(branch), None) => format!(" on {}", escape(branch)),
        (None, Some(head)) => format!(" at {}", escape(short_oid(head))),
        (None, None) => String::new(),
    };
    let by = handover
        .session
        .as_deref()
        .map(|id| format!(" by session {}", escape(id)))
        .unwrap_or_default();
    writeln!(
        output,
        "- written: {}{at}{by}",
        utc_minute(handover.written_at)
    )
    .unwrap();
    for (label, text) in [
        ("unfinished", &handover.unfinished),
        ("for the next agent", &handover.next),
        ("surprised by", &handover.surprised),
    ] {
        if let Some(text) = text {
            // The whole field stays visible, escaped: a multiline handover
            // keeps every line rather than forging new ones.
            writeln!(output, "- {label}: {}", escape(text)).unwrap();
        }
    }
}

/// A sub-section heading. No leading blank line: the `###` marker itself
/// distinguishes adjacent sub-blocks (e.g. Staged / Unstaged under Working tree).
fn write_h3(output: &mut String, title: &str) {
    writeln!(output, "### {title}").unwrap();
}

fn write_str_list(output: &mut String, items: &[String], empty: &str) {
    if items.is_empty() {
        writeln!(output, "- {empty}").unwrap();
    } else {
        for item in items.iter().take(MAX_LIST_SHOWN) {
            writeln!(output, "- {item}").unwrap();
        }
        write_more_line(output, items.len(), MAX_LIST_SHOWN, "");
    }
}

fn write_path_list(output: &mut String, items: &[std::path::PathBuf], empty: &str) {
    if items.is_empty() {
        writeln!(output, "- {empty}").unwrap();
    } else {
        for item in items.iter().take(MAX_LIST_SHOWN) {
            writeln!(output, "- {}", crate::path_codec::display(item)).unwrap();
        }
        write_more_line(output, items.len(), MAX_LIST_SHOWN, "");
    }
}

/// A working-tree list of the repository's work, as the counts are: the
/// generated paths among `items` (Toimija's own files, which Git lists where
/// the repository does not ignore them, and `.sykli/`) are left out of the list and
/// counted in one line after it. The JSON lists every path.
fn write_work_changes(output: &mut String, items: &[ChangedFile]) {
    let work: Vec<ChangedFile> = crate::git::work_files(items).cloned().collect();
    write_changed_list(output, &work, "none");
    write_generated_line(output, items.len() - work.len());
}

/// [`write_work_changes`] for a list of paths.
fn write_work_paths(output: &mut String, items: &[std::path::PathBuf]) {
    let work: Vec<std::path::PathBuf> = crate::git::work_paths(items).cloned().collect();
    write_path_list(output, &work, "none");
    write_generated_line(output, items.len() - work.len());
}

fn write_generated_line(output: &mut String, generated: usize) {
    if generated > 0 {
        writeln!(
            output,
            "- {generated} generated, not counted: Toimija's own files and `.sykli/` \
             (the JSON lists them)"
        )
        .unwrap();
    }
}

fn write_changed_list(output: &mut String, items: &[ChangedFile], empty: &str) {
    if items.is_empty() {
        writeln!(output, "- {empty}").unwrap();
    } else {
        for item in items.iter().take(MAX_LIST_SHOWN) {
            if let Some(original) = &item.original_path {
                let similarity = item
                    .similarity
                    .map(|score| format!(" ({score}%)"))
                    .unwrap_or_default();
                writeln!(
                    output,
                    "- {} {} -> {}{}",
                    status_label(&item.status),
                    crate::path_codec::display(original),
                    crate::path_codec::display(&item.path),
                    similarity
                )
                .unwrap();
            } else {
                writeln!(
                    output,
                    "- {} {}",
                    status_label(&item.status),
                    crate::path_codec::display(&item.path)
                )
                .unwrap();
            }
        }
        write_more_line(output, items.len(), MAX_LIST_SHOWN, "");
    }
}

fn write_more_line(output: &mut String, total: usize, shown: usize, indent: &str) {
    if total > shown {
        writeln!(
            output,
            "{indent}- ... and {} more (truncated)",
            total - shown
        )
        .unwrap();
    }
}

pub fn render_validation_plan(plan: &ValidationPlan) -> String {
    let mut output = String::new();
    write_h2(&mut output, "Validation plan");
    writeln!(&mut output, "- source: {}", source_label(&plan.source)).unwrap();
    if let Some(gate) = &plan.gate {
        write_h3(&mut output, &format!("Gate ({})", gate.contract));
        writeln!(&mut output, "- {}", gate.command).unwrap();
        if gate.tasks.is_empty() {
            writeln!(&mut output, "- tasks: none named (see Notes)").unwrap();
        } else {
            writeln!(&mut output, "- tasks: {}", gate.tasks.join(", ")).unwrap();
        }
        match &gate.land {
            Some(land) => write_landing(&mut output, &gate.contract, gate.review.as_deref(), land),
            None => {
                if let Some(review) = &gate.review {
                    write_review_step(&mut output, review);
                }
            }
        }
    }
    if !plan.focused.is_empty() {
        write_h3(&mut output, "Focused (from changed surface)");
        writeln!(
            &mut output,
            "- derived from the changed surface — a fast first pass, not a substitute for the full run"
        )
        .unwrap();
        write_str_list(&mut output, &plan.focused, "none");
    }
    // Beside a declared gate only the tiers the repo config adds are shown;
    // without one every tier renders, an empty one as `none`.
    for (title, commands) in [
        ("Fast", &plan.fast),
        ("Strict", &plan.strict),
        ("Full", &plan.full),
        ("Privileged", &plan.privileged),
    ] {
        if plan.gate.is_some() && commands.is_empty() {
            continue;
        }
        write_h3(&mut output, title);
        write_str_list(&mut output, commands, "none");
    }
    write_h3(&mut output, "Notes");
    write_str_list(&mut output, &plan.notes, "none");
    output
}

fn write_review_step(output: &mut String, review: &str) {
    writeln!(
        output,
        "- then: {review} (sykli's pre-push hook needs it where installed)"
    )
    .unwrap();
}

/// What a push needs after the gate's proof, as the contract's `land`
/// declares it: the review unless it is off, and a person's approval where
/// the change touches a `person` path, with the paths changed here that
/// wait for one. A workflow that cannot be read is said to be unknown.
fn write_landing(
    output: &mut String,
    contract: &str,
    review: Option<&str>,
    land: &crate::land::Landing,
) {
    if let Some(why) = &land.unreadable {
        // Why may quote a key or pattern of the file: escaped, as a path is.
        let why = crate::path_codec::display(std::path::Path::new(why));
        writeln!(
            output,
            "- then: unknown: the landing workflow in {contract} cannot be read ({why})"
        )
        .unwrap();
        return;
    }
    match (land.review, review) {
        (Some(crate::land::Review::Off), _) => {
            writeln!(output, "- then: no review (land.review is off)").unwrap();
        }
        (_, Some(review)) => write_review_step(output, review),
        (_, None) => {}
    }
    if land.person.is_empty() {
        return;
    }
    // Patterns and paths are written as every packet path is: a newline in
    // one never forges a line.
    let patterns: Vec<String> = land
        .person
        .iter()
        .map(|pattern| crate::path_codec::display(std::path::Path::new(pattern)))
        .collect();
    writeln!(
        output,
        "- then: a person's `sykli approve \"<why>\"` where the change touches: {}",
        joined(&patterns)
    )
    .unwrap();
    match land.touched.as_deref() {
        None => writeln!(output, "- waits for a person: unknown (see Notes)").unwrap(),
        Some([]) => writeln!(
            output,
            "- waits for a person: none of the paths changed here"
        )
        .unwrap(),
        Some(touched) => {
            let touched: Vec<String> = touched
                .iter()
                .map(|path| crate::path_codec::display(path))
                .collect();
            writeln!(output, "- waits for a person: {}", joined(&touched)).unwrap()
        }
    }
}

/// Items on one line, at most [`MAX_LIST_SHOWN`] of them, saying how many
/// more there are.
fn joined(items: &[String]) -> String {
    let mut line = items
        .iter()
        .take(MAX_LIST_SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX_LIST_SHOWN {
        write!(line, ", and {} more", items.len() - MAX_LIST_SHOWN).unwrap();
    }
    line
}

fn primary_language_evidence(kind: RepoKind) -> &'static str {
    crate::adapters::pack::for_kind(kind)
        .map(|pack| pack.root_evidence)
        .unwrap_or("no recognized root manifest")
}

pub fn render_context_markdown(packet: &ContextPacket, budget: usize) -> String {
    let mut output = String::new();
    writeln!(&mut output, "# Toimija Context").unwrap();
    // Demonstrate, not just assert, that reading the packet is
    // cheaper than rediscovery. Honest counts from data already computed.
    writeln!(
        &mut output,
        "- compiled-from: {} changed file(s), {} recent commit(s) — reading this replaces that discovery",
        packet.changed_surface.len(),
        packet.git.recent_commits.len(),
    )
    .unwrap();
    if packet.for_diff {
        writeln!(
            &mut output,
            "\nMode: for-diff. Impact analysis: not yet available."
        )
        .unwrap();
    }

    write_h2(&mut output, "Repo");
    writeln!(&mut output, "- name: {}", escape(&packet.repo.name)).unwrap();
    writeln!(
        &mut output,
        "- role: {}",
        escape(packet.repo.role.as_deref().unwrap_or(UNSET_HINT))
    )
    .unwrap();
    writeln!(
        &mut output,
        "- not: {}",
        if packet.repo.not_roles.is_empty() {
            UNSET_HINT.to_string()
        } else {
            packet
                .repo
                .not_roles
                .iter()
                .map(|role| escape(role))
                .collect::<Vec<_>>()
                .join(", ")
        }
    )
    .unwrap();
    writeln!(&mut output, "- kind: {:?}", packet.repo_kind).unwrap();

    write_h2(&mut output, "Languages");
    writeln!(
        &mut output,
        "- primary: {} ({})",
        packet.repo_kind.label(),
        primary_language_evidence(packet.repo_kind)
    )
    .unwrap();
    if packet.secondary_languages.is_empty() {
        writeln!(&mut output, "- also present: none").unwrap();
    } else {
        for language in packet.secondary_languages.iter().take(MAX_LIST_SHOWN) {
            writeln!(
                &mut output,
                "- also present: {} ({}; manifest: {})",
                language.kind.label(),
                crate::path_codec::display(&language.root),
                crate::path_codec::display(&language.manifest)
            )
            .unwrap();
        }
        write_more_line(
            &mut output,
            packet.secondary_languages.len(),
            MAX_LIST_SHOWN,
            "",
        );
    }

    // The session block renders only under `toimija run`: the agent reads its
    // own declared identity back.
    if let Some(session) = &packet.session {
        write_h2(&mut output, "Session");
        writeln!(&mut output, "- id: {}", escape(&session.id)).unwrap();
        if let Some(name) = &session.name {
            writeln!(&mut output, "- name: {}", escape(name)).unwrap();
        }
        if let Some(role) = &session.role {
            writeln!(&mut output, "- role: {}", escape(role)).unwrap();
        }
        writeln!(
            &mut output,
            "- intent: {}",
            escape(session.intent.as_deref().unwrap_or("unknown"))
        )
        .unwrap();
        writeln!(
            &mut output,
            "- declared scope: {}",
            if session.scope.is_empty() {
                "none".to_string()
            } else {
                session
                    .scope
                    .iter()
                    .map(|path| escape(path))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        )
        .unwrap();
    }

    // What the last agent on this work left for the next, early: it is
    // the first thing to know on entering.
    if let Some(handover) = &packet.handover {
        write_handover(&mut output, handover);
    }

    // A branch whose commits the default branch already has: nothing is left
    // on it to land, though a session or uncommitted changes may still be
    // here. Said before the works, so a reader does not start looking for
    // committed work that is not there.
    if let Some(in_base) = &packet.in_base {
        write_h2(&mut output, "Branch state");
        let base = &in_base.base;
        let at = short_oid(&in_base.tip);
        let mut said =
            format!("- already in {base} at {at}: the branch adds no commits of its own.");
        let session_on_branch = packet.session.is_some()
            || packet.git.branch.as_deref().is_some_and(|branch| {
                packet
                    .works
                    .iter()
                    .any(|work| work.branch.as_deref() == Some(branch) && !work.sessions.is_empty())
            });
        match (session_on_branch, packet.git.dirty) {
            (true, true) => {
                said.push_str(" A session is on it; this worktree has uncommitted changes.")
            }
            (true, false) => said.push_str(" A session is on it."),
            (false, true) => said.push_str(" This worktree has uncommitted changes."),
            // Another session may be on it in a terminal this packet cannot
            // see, so this names committed work, never "no work at all".
            (false, false) => said.push_str(" No committed work is here to continue."),
        }
        writeln!(&mut output, "{said}").unwrap();
    }

    // The branch's open PR and where it stands (WP-13, toimija#333): early,
    // beside the branch state, because it is where the work stands. One
    // line where `gh` could not answer; the composed block where it could.
    // Always rendered when present — a budget never cuts a said unknown.
    if let Some(pr) = &packet.pr {
        write_h2(&mut output, "PR");
        writeln!(&mut output, "{}", crate::pr::headline(pr)).unwrap();
        for row in crate::pr::rows(pr) {
            writeln!(&mut output, "  {}", row.text).unwrap();
        }
    }

    // In the main working copy: the repository's works that have a handover
    // or a session, wherever they are checked out. Open work first.
    if !packet.works.is_empty() {
        write_h2(&mut output, "Works");
        writeln!(
            &mut output,
            "Newest first: open work — a branch with an open session, or a handover \
             whose commits the default branch does not have — then notes on branches \
             it already has, in any of this repository's worktrees."
        )
        .unwrap();
        crate::work::render_works(
            &mut output,
            &packet.works,
            packet.more_works,
            packet.more_in_base,
            "",
        );
    }

    // What this repository is part of, and what connects to it: durable
    // context the agent would otherwise have to be told.
    if let Some(membership) = &packet.workspace {
        crate::workspace::render_membership(&mut output, membership);
    }

    // The contract renders on every packet and early.
    write_workset_contract(&mut output);

    write_h2(&mut output, "Git");
    writeln!(
        &mut output,
        "- branch: {}",
        packet.git.branch.as_deref().unwrap_or("unavailable")
    )
    .unwrap();
    writeln!(
        &mut output,
        "- HEAD: {}",
        packet.git.head_oid.as_deref().unwrap_or("unavailable")
    )
    .unwrap();
    writeln!(&mut output, "- detached: {}", packet.git.detached).unwrap();
    writeln!(
        &mut output,
        "- upstream: {}",
        packet.git.upstream.as_deref().unwrap_or("unavailable")
    )
    .unwrap();
    writeln!(
        &mut output,
        "- ahead/behind: {}",
        ahead_behind_label(&packet.git)
    )
    .unwrap();
    writeln!(&mut output, "- merge-base: {}", merge_base_label(packet)).unwrap();
    // Said only when Git is part-way through something: what an agent must
    // know before it touches the tree.
    let in_progress = match &packet.git_operation {
        GitOperation::None => None,
        GitOperation::Merge => Some("merge"),
        GitOperation::Rebase => Some("rebase"),
        GitOperation::CherryPick => Some("cherry-pick"),
        GitOperation::Revert => Some("revert"),
        GitOperation::Bisect => Some("bisect"),
        GitOperation::Unverifiable { reason } => {
            writeln!(&mut output, "- operation: unknown ({reason})").unwrap();
            None
        }
    };
    if let Some(operation) = in_progress {
        writeln!(&mut output, "- operation: {operation} in progress").unwrap();
    }
    writeln!(&mut output, "- dirty: {}", packet.git.dirty).unwrap();
    // The counts are the repository's work, as `dirty` is; generated paths
    // (Toimija's own and `.sykli/`) are counted apart.
    let git = &packet.git;
    let counts = [
        (
            "staged",
            crate::git::work_files(&git.staged_files).count(),
            git.staged_files.len(),
        ),
        (
            "unstaged",
            crate::git::work_files(&git.unstaged_files).count(),
            git.unstaged_files.len(),
        ),
        (
            "untracked",
            crate::git::work_paths(&git.untracked_files).count(),
            git.untracked_files.len(),
        ),
        (
            "conflicts",
            crate::git::work_paths(&git.conflicted_files).count(),
            git.conflicted_files.len(),
        ),
    ];
    for (label, work, all) in counts {
        let generated = all - work;
        if generated == 0 {
            writeln!(&mut output, "- {label}: {work}").unwrap();
        } else {
            writeln!(
                &mut output,
                "- {label}: {work} (+{generated} generated, not counted)"
            )
            .unwrap();
        }
    }
    if let Some(line) = crate::worktrees::packet_line(&packet.finished_worktrees) {
        writeln!(&mut output, "{line}").unwrap();
    }

    write_h2(&mut output, "Git state");
    writeln!(
        &mut output,
        "Toimija starts from Git’s state machine: HEAD, index, working tree, branch, and merge-base."
    )
    .unwrap();

    write_session_drift(&mut output, packet);
    write_branch_surface(&mut output, packet);

    write_read_first(&mut output, packet);

    output.push_str(&render_validation_plan(&packet.validation_plan));

    write_h2(&mut output, "Warnings");
    write_str_list(&mut output, &packet.warnings, "none");

    write_h2(&mut output, "Configured exclusions");
    // An instruction, not an inventory.
    if !packet.safe_to_ignore.is_empty() {
        writeln!(&mut output, "Do not scan:").unwrap();
    }
    write_path_list(&mut output, &packet.safe_to_ignore, "none");

    write_changed_surface(&mut output, packet);

    // Optional sections are selected atomically. A budget may omit a whole
    // section, never cut a path or silently drop safety-critical state.
    let mut optional = Vec::new();
    let mut recent = String::new();
    write_recent_commits(&mut recent, packet);
    optional.push(("recent commits", packet.git.recent_commits.len(), recent));
    let mut worktree = String::new();
    if packet.for_diff {
        write_diff_focus(&mut worktree, packet);
    } else {
        write_worktree_breakdown(&mut worktree, packet);
    }
    let worktree_items = packet.git.branch_files.len()
        + packet.git.staged_files.len()
        + packet.git.unstaged_files.len()
        + packet.git.untracked_files.len()
        + packet.git.conflicted_files.len();
    optional.push(("working-tree details", worktree_items, worktree));

    append_optional_sections(&mut output, budget, optional);
    output
}

fn append_optional_sections(
    output: &mut String,
    budget: usize,
    sections: Vec<(&'static str, usize, String)>,
) {
    let mut omitted = Vec::new();
    for (name, count, section) in sections {
        if output.len() + section.len() <= budget {
            output.push_str(&section);
        } else if count > 0 {
            omitted.push((name, count));
        }
    }
    if omitted.is_empty() {
        return;
    }
    write_h2(output, "Budget omissions");
    for (name, count) in omitted {
        writeln!(output, "- {name}: {count} item(s)").unwrap();
    }
    writeln!(
        output,
        "- full evidence: `toimija enter --json`\n\n\
         Output truncated to fit approximate budget."
    )
    .unwrap();
}

/// The repository's own entries (`repo config`, `important doc`) always render,
/// first, however many there are; the changed files and their tests fill what
/// is left of the list's cap, so a wide branch cannot push the owner's
/// "read this first" out of the packet.
fn write_read_first(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Read first");
    if packet.read_first.is_empty() {
        writeln!(output, "- none").unwrap();
        return;
    }
    let configured = |entry: &&crate::context::ReadFirstEntry| {
        entry.reason == "repo config" || entry.reason == "important doc"
    };
    let (owned, derived): (Vec<_>, Vec<_>) = packet.read_first.iter().partition(configured);
    let room = MAX_LIST_SHOWN.saturating_sub(owned.len());
    for entry in owned.iter().chain(derived.iter().take(room)) {
        writeln!(
            output,
            "- {} ({})",
            crate::path_codec::display(&entry.path),
            entry.reason
        )
        .unwrap();
    }
    write_more_line(output, derived.len(), room, "");
}

fn write_workset_contract(output: &mut String) {
    write_h2(output, "Workset contract");
    writeln!(
        output,
        "Work from this packet's Changed surface and Read first; they are your working\n\
         set, not a preamble. A session's declared scope is intent, not evidence.\n\
         Configured exclusions are do-not-scan. You MAY read outside the\n\
         workset when a concrete unresolved dependency requires it — but you MUST\n\
         declare the expansion first: `toimija intent \"<why>\" --scope <path>` (or, if\n\
         you are not under a session, state the expansion and its reason in your\n\
         visible output). Expansion is never forbidden; invisible expansion is."
    )
    .unwrap();
}

/// `<n> ahead, <m> behind <ref> (<what the ref is>)`, or why it is unknown.
fn ahead_behind_label(git: &crate::git::GitState) -> String {
    // WP-08B WI-6b (review rounds 1-2, blocking): an unrepresentable upstream
    // name is never read as "no upstream and no remote default branch" — the
    // gap says what is unknown, and counts are attributed to what they were
    // actually counted against, never misattributed to the upstream.
    if let Some(gap) = git
        .identity_gaps
        .iter()
        .find(|gap| gap.contains("branch.upstream"))
    {
        return match (git.ahead, git.behind, git.ahead_behind_ref.as_deref()) {
            // Counted against a named ref (the remote default branch, when
            // the upstream is gone and Git supplied no branch.ab): attributed
            // to that ref, with the upstream's gap said alongside.
            (Some(ahead), Some(behind), Some(against)) => format!(
                "{ahead} ahead, {behind} behind {against} (the upstream's name could not be represented: {gap})"
            ),
            // Counted against the upstream itself, whose name is the gap.
            (Some(ahead), Some(behind), None) => format!(
                "{ahead} ahead, {behind} behind an upstream whose name could not be represented ({gap})"
            ),
            _ => format!("unknown — {gap}"),
        };
    }
    match (git.ahead, git.behind, git.ahead_behind_ref.as_deref()) {
        (Some(ahead), Some(behind), Some(against)) => {
            let kind = match git.upstream.as_deref() {
                Some(upstream) if upstream == against => "upstream",
                Some(_) => "upstream gone",
                None => "no upstream",
            };
            format!("{ahead} ahead, {behind} behind {against} ({kind})")
        }
        // A ref named but not counted: only a shallow repository leaves them so.
        (None, None, Some(against)) => {
            format!(
                "unknown — the repository is shallow; Git cannot count against {against} past the cut"
            )
        }
        _ => "unknown — no upstream and no remote default branch".to_string(),
    }
}

/// Render the merge-base as `<base> @ <oid>` when both are known, the bare oid
/// when only the oid is known, or `unavailable`.
fn merge_base_label(packet: &ContextPacket) -> String {
    match (packet.git.merge_base.as_deref(), packet.git.base.as_deref()) {
        (Some(oid), Some(base)) => format!("{base} @ {oid}"),
        (Some(oid), None) => oid.to_string(),
        (None, _) => "unavailable".to_string(),
    }
}

/// The branch surface is the observed diff since the selected merge-base, as
/// opposed to dirty state, which is only what changed in the worktree now.
fn write_branch_surface(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Branch surface");
    match packet.git.merge_base.as_deref() {
        Some(merge_base) => {
            writeln!(
                output,
                "- compared against: {}",
                packet.git.base.as_deref().unwrap_or("unavailable")
            )
            .unwrap();
            writeln!(output, "- merge-base: {merge_base}").unwrap();
            // A failed branch diff must never read as "0 files changed" —
            // render the blind spot instead of the count.
            if packet.git.branch_diff_coverage.is_available() {
                writeln!(
                    output,
                    "- files changed since merge-base: {}",
                    packet.git.branch_files.len()
                )
                .unwrap();
            } else {
                writeln!(
                    output,
                    "- files changed since merge-base: unknown — collection {}{}",
                    packet.git.branch_diff_coverage.status,
                    packet
                        .git
                        .branch_diff_coverage
                        .reason
                        .as_deref()
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default()
                )
                .unwrap();
            }
        }
        None => {
            writeln!(
                output,
                "- unavailable: no merge-base with {}",
                packet.git.base.as_deref().unwrap_or("origin/main")
            )
            .unwrap();
        }
    }
}

fn write_session_drift(output: &mut String, packet: &ContextPacket) {
    let Some(session) = &packet.session else {
        return;
    };
    let branch_moved = match (&session.entry_branch, &packet.git.branch) {
        (Some(entry), Some(current)) if entry != current => Some((entry, current)),
        _ => None,
    };
    let head_moved = match (&session.entry_head, &packet.git.head_oid) {
        (Some(entry), Some(current)) if entry != current => Some((entry, current)),
        _ => None,
    };
    if branch_moved.is_none() && head_moved.is_none() {
        return;
    }
    write_h2(output, "Session drift");
    if let Some((entry, current)) = branch_moved {
        writeln!(
            output,
            "- branch: {} → {} (moved since entry)",
            escape(entry),
            escape(current)
        )
        .unwrap();
    }
    if let Some((entry, current)) = head_moved {
        writeln!(
            output,
            "- HEAD: {} → {} (moved since entry)",
            escape(short_oid(entry)),
            escape(short_oid(current))
        )
        .unwrap();
    }
}

fn short_oid(oid: &str) -> &str {
    let end = oid.char_indices().nth(7).map_or(oid.len(), |(at, _)| at);
    &oid[..end]
}

/// A short window of recent history (capped), so an agent sees what the branch
/// has been doing without running `git log` itself. Already collected in
/// GitState; this only renders it.
const RECENT_COMMITS_SHOWN: usize = 5;

fn write_recent_commits(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Recent commits");
    if packet.git.recent_commits.is_empty() {
        writeln!(output, "- none").unwrap();
    } else {
        for commit in packet.git.recent_commits.iter().take(RECENT_COMMITS_SHOWN) {
            writeln!(output, "- {} {}", commit.oid, commit.summary).unwrap();
        }
    }
}

/// The plain-mode breakdown that keeps staged, unstaged, and untracked
/// separate so an agent does not lose track of files it created but never
/// added. `--for-diff` renders the richer diff focus instead.
fn write_worktree_breakdown(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Working tree");
    write_h3(output, "Staged");
    write_work_changes(output, &packet.git.staged_files);
    write_h3(output, "Unstaged");
    write_work_changes(output, &packet.git.unstaged_files);
    write_h3(output, "Untracked");
    write_work_paths(output, &packet.git.untracked_files);
    write_h3(output, "Conflicts");
    write_work_paths(output, &packet.git.conflicted_files);
}

/// The changed surface, labelled with the source it was derived from so the
/// reader knows whether branch-diff evidence informed it.
fn write_changed_surface(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Changed surface");
    writeln!(
        output,
        "- source: {}",
        changed_surface_source_label(packet.changed_surface_source)
    )
    .unwrap();
    if packet.changed_surface.is_empty() {
        writeln!(output, "- files: none").unwrap();
    } else {
        writeln!(
            output,
            "- {} files — see Read first",
            packet.changed_surface.len()
        )
        .unwrap();
    }
}

fn changed_surface_source_label(source: ChangedSurfaceSource) -> &'static str {
    match source {
        ChangedSurfaceSource::BranchDiffSinceMergeBase => "branch diff since merge-base",
        ChangedSurfaceSource::WorkingTreeAndIndex => "working tree and index",
        ChangedSurfaceSource::Unknown => "unknown; no HEAD and no local changes",
    }
}

fn write_diff_focus(output: &mut String, packet: &ContextPacket) {
    write_h2(output, "Diff focus");
    write_h3(output, "Committed since base");
    write_changed_list(output, &packet.git.branch_files, "none");
    write_h3(output, "Staged");
    write_work_changes(output, &packet.git.staged_files);
    write_h3(output, "Unstaged");
    write_work_changes(output, &packet.git.unstaged_files);
    write_h3(output, "Untracked");
    write_work_paths(output, &packet.git.untracked_files);
    write_h3(output, "Conflicts");
    write_work_paths(output, &packet.git.conflicted_files);
}

fn status_label(status: &ChangeStatus) -> &'static str {
    match status {
        ChangeStatus::Added => "added",
        ChangeStatus::Modified => "modified",
        ChangeStatus::Deleted => "deleted",
        ChangeStatus::Renamed => "renamed",
        ChangeStatus::Copied => "copied",
        ChangeStatus::Untracked => "untracked",
        ChangeStatus::Unknown(_) => "unknown",
    }
}

fn source_label(source: &ValidationSource) -> &'static str {
    match source {
        ValidationSource::RepoConfig => "repo config",
        ValidationSource::Inferred => "inferred",
        ValidationSource::InferredAndRepoConfig => "inferred and repo config",
        ValidationSource::Sykli => "sykli.json",
        ValidationSource::SykliAndRepoConfig => "sykli.json and repo config",
        ValidationSource::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// WP-08B WI-6b (review rounds 1-2, blocking): an unrepresentable upstream
    /// name is never rendered as "no upstream and no remote default branch",
    /// and counts are attributed to what they were counted against — never
    /// misattributed to the upstream. The gap arm removed or made
    /// ref-blind, the old catch-all lies and this goes red.
    #[test]
    fn an_unrepresentable_upstream_is_not_rendered_as_no_upstream() {
        let git = |ahead, behind, ahead_behind_ref: Option<&str>| crate::git::GitState {
            repo_root: PathBuf::from("/repo"),
            git_dir: None,
            branch: Some("feat/x".to_string()),
            head_oid: Some("abc".to_string()),
            upstream: None,
            ahead,
            behind,
            ahead_behind_ref: ahead_behind_ref.map(str::to_owned),
            base: None,
            merge_base: None,
            detached: false,
            dirty: false,
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            untracked_files: Vec::new(),
            conflicted_files: Vec::new(),
            conflict_entries: Vec::new(),
            branch_files: Vec::new(),
            branch_diff_coverage: crate::coverage::Coverage::unrecorded(),
            recent_commits: Vec::new(),
            identity_gaps: vec![
                "branch.upstream is not UTF-8 and cannot be represented exactly".to_string(),
            ],
        };
        // Counts against the upstream itself, whose name is the gap.
        let label = ahead_behind_label(&git(Some(2), Some(1), None));
        assert!(label.contains("2 ahead, 1 behind"), "{label}");
        assert!(label.contains("could not be represented"), "{label}");
        assert!(
            !label.contains("no upstream and no remote default branch"),
            "{label}"
        );
        // Counts against a named ref (the remote default branch, the
        // upstream gone): attributed to that ref, never to the upstream.
        let label = ahead_behind_label(&git(Some(2), Some(1), Some("refs/remotes/origin/main")));
        assert!(
            label.contains("2 ahead, 1 behind refs/remotes/origin/main"),
            "{label}"
        );
        assert!(label.contains("could not be represented"), "{label}");
        assert!(
            !label.contains("behind an upstream whose name"),
            "counts against a named ref must not be misattributed: {label}"
        );
        // No counts: unknown, with the gap said.
        let label = ahead_behind_label(&git(None, None, None));
        assert!(label.contains("unknown"), "{label}");
        assert!(label.contains("branch.upstream"), "{label}");
        assert!(
            !label.contains("no upstream and no remote default branch"),
            "{label}"
        );
    }

    #[test]
    fn utc_minute_is_the_civil_date_and_time() {
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
        // A leap day, and a time within it (checked against `date -u -r`).
        assert_eq!(utc_minute(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(utc_minute(1_794_000_000), "2026-11-06 21:20 UTC");
    }

    use crate::config::RepoConfig;
    use crate::context::ContextPacket;
    use crate::git::GitState;
    use crate::repo::{RepoInfo, RepoKind};

    fn packet() -> ContextPacket {
        ContextPacket {
            schema: crate::context::CONTEXT_SCHEMA.to_string(),
            repo: RepoInfo {
                name: "demo".to_string(),
                role: Some("tool".to_string()),
                not_roles: Vec::new(),
                important_docs: Vec::new(),
                boundaries: Vec::new(),
            },
            repo_kind: RepoKind::Rust,
            secondary_languages: Vec::new(),
            git: GitState {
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
                dirty: false,
                staged_files: Vec::new(),
                unstaged_files: Vec::new(),
                untracked_files: Vec::new(),
                conflicted_files: Vec::new(),
                conflict_entries: Vec::new(),
                branch_files: Vec::new(),
                branch_diff_coverage: crate::coverage::Coverage::unrecorded(),
                recent_commits: Vec::new(),
                identity_gaps: Vec::new(),
            },
            changed_surface: Vec::new(),
            changed_surface_source: crate::context::ChangedSurfaceSource::WorkingTreeAndIndex,
            read_first: Vec::new(),
            safe_to_ignore: Vec::new(),
            validation_plan: crate::validate::validation_plan(
                Path::new("/repo"),
                &RepoConfig::default(),
                RepoKind::Rust,
            ),
            warnings: vec!["No upstream detected. Branch divergence is unavailable.".to_string()],
            git_operation: crate::context::GitOperation::None,
            for_diff: false,
            default_budget: Some(4000),
            session: None,
            handover: None,
            in_base: None,
            works: Vec::new(),
            more_works: 0,
            more_in_base: 0,
            finished_worktrees: Vec::new(),
            workspace: None,
            pr: None,
        }
    }

    #[test]
    fn markdown_includes_key_sections() {
        let rendered = render_context_markdown(&packet(), 4000);
        assert!(rendered.contains("# Toimija Context"));
        assert!(rendered.contains("## Repo"));
        assert!(rendered.contains("## Git"));
        assert!(rendered.contains("## Validation plan"));
        // Repo-level packets carry no session identity.
        assert!(!rendered.contains("## Session"));
    }

    #[test]
    fn branch_state_names_a_session_the_works_already_list() {
        let mut with_session = packet();
        with_session.git.branch = Some("fix/x".to_string());
        with_session.in_base = Some(crate::work::InBase {
            base: "origin/main".to_string(),
            tip: "a".repeat(40),
        });
        with_session.works = vec![crate::work::Work {
            branch: Some("fix/x".to_string()),
            at: 0,
            sessions: vec![crate::work::WorkSession {
                id: "1-1".to_string(),
                agent: "codex".to_string(),
                liveness: "live".to_string(),
                intent: None,
                scope: Vec::new(),
                seen_at: 0,
            }],
            handover: None,
            branch_deleted: false,
            in_base: None,
        }];
        let rendered = render_context_markdown(&with_session, 4000);
        assert!(rendered.contains("A session is on it."), "{rendered}");
        assert!(!rendered.contains("uncommitted changes"), "{rendered}");

        // A session and uncommitted work are both named: one does not hide
        // the other.
        with_session.git.dirty = true;
        let rendered = render_context_markdown(&with_session, 4000);
        assert!(
            rendered.contains("A session is on it; this worktree has uncommitted changes."),
            "{rendered}"
        );
    }

    #[test]
    fn failed_branch_diff_renders_unknown_not_zero() {
        // A failed collection must never read as "0 files
        // changed" — the blind spot is rendered in place of the count.
        let mut failed = packet();
        failed.git.base = Some("origin/main".to_string());
        failed.git.merge_base = Some("baseoid".to_string());
        failed.git.branch_diff_coverage =
            crate::coverage::Coverage::failed("git diff", "git exited with status 128");
        let rendered = render_context_markdown(&failed, 4000);
        assert!(rendered.contains(
            "- files changed since merge-base: unknown — collection failed (git exited with status 128)"
        ));
        assert!(!rendered.contains("- files changed since merge-base: 0"));

        let mut available = packet();
        available.git.base = Some("origin/main".to_string());
        available.git.merge_base = Some("baseoid".to_string());
        available.git.branch_diff_coverage = crate::coverage::Coverage::available("git diff");
        let rendered = render_context_markdown(&available, 4000);
        assert!(rendered.contains("- files changed since merge-base: 0"));
    }

    #[test]
    fn workset_contract_renders_on_every_packet() {
        // Repo-level and per-session packets alike carry the
        // contract, and it renders before Git so budget truncation keeps it.
        let repo_level = render_context_markdown(&packet(), 4000);
        assert!(repo_level.contains("## Workset contract"));
        assert!(repo_level.contains("invisible expansion is."));

        let mut with_session = packet();
        with_session.session = Some(crate::context::SessionBlock {
            id: "100-1".to_string(),
            name: None,
            role: None,
            intent: None,
            scope: Vec::new(),
            entry_branch: None,
            entry_head: None,
        });
        let rendered = render_context_markdown(&with_session, 4000);
        let contract = rendered.find("## Workset contract").unwrap();
        assert!(rendered.find("## Session").unwrap() < contract);
        assert!(contract < rendered.find("## Git\n").unwrap());
    }

    #[test]
    fn session_block_renders_identity_on_per_session_packets() {
        let mut packet = packet();
        packet.session = Some(crate::context::SessionBlock {
            id: "100-1".to_string(),
            name: None,
            role: None,
            intent: Some("test drive 2".to_string()),
            scope: vec!["src/a.rs".to_string()],
            entry_branch: None,
            entry_head: None,
        });
        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("## Session"));
        assert!(rendered.contains("- id: 100-1"));
        assert!(rendered.contains("- intent: test drive 2"));
        assert!(rendered.contains("- declared scope: src/a.rs"));
    }

    #[test]
    fn session_drift_compares_entry_to_current_git_state() {
        let mut packet = packet();
        packet.git.branch = Some("feat/after".to_string());
        packet.git.head_oid = Some("bbbbbbb222".to_string());
        packet.session = Some(crate::context::SessionBlock {
            id: "100-1".to_string(),
            name: None,
            role: None,
            intent: Some("move safely".to_string()),
            scope: Vec::new(),
            entry_branch: Some("feat/before".to_string()),
            entry_head: Some("aaaaaaa111".to_string()),
        });

        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("## Session drift"));
        assert!(rendered.contains("- branch: feat/before → feat/after (moved since entry)"));
        assert!(rendered.contains("- HEAD: aaaaaaa → bbbbbbb (moved since entry)"));

        packet.session.as_mut().unwrap().entry_branch = packet.git.branch.clone();
        packet.session.as_mut().unwrap().entry_head = packet.git.head_oid.clone();
        assert!(!render_context_markdown(&packet, 4000).contains("## Session drift"));
    }

    #[test]
    fn budget_preserves_high_value_sections_over_raw_lists() {
        let mut packet = packet();
        // A large working tree + changed surface that, in document order, would
        // starve the sections that matter most.
        packet.git.unstaged_files = (0..40)
            .map(|i| ChangedFile {
                path: PathBuf::from(format!("src/some/deep/module_{i:02}.rs")),
                status: ChangeStatus::Modified,
                index_entry: None,
                original_path: None,
                similarity: None,
            })
            .collect();
        packet.changed_surface = (0..40)
            .map(|i| PathBuf::from(format!("src/some/deep/module_{i:02}.rs")))
            .collect();
        // 1000 bytes of headroom past the mandatory Workset contract block,
        // which renders early by design and always survives.
        let rendered = render_context_markdown(&packet, 1600);
        assert!(rendered.contains("Output truncated"));
        assert!(
            rendered.contains("## Workset contract"),
            "contract must survive truncation"
        );
        // Validation and Warnings precede the raw lists, so they survive.
        assert!(
            rendered.contains("## Validation plan"),
            "validation must survive truncation"
        );
        assert!(
            rendered.contains("## Warnings"),
            "warnings must survive truncation"
        );
        assert!(rendered.contains("## Configured exclusions"));
        assert!(rendered.contains("## Changed surface"));
        assert!(rendered.contains("## Budget omissions"));
        assert!(rendered.contains("- working-tree details: 40 item(s)"));
        assert!(!rendered.contains("- recent commits: 0 item(s)"));
        assert!(!rendered.contains("## Working tree"));
    }

    #[test]
    fn small_budget_preserves_mandatory_context_without_fake_omissions() {
        let rendered = render_context_markdown(&packet(), 100);
        assert!(rendered.contains("## Workset contract"));
        assert!(rendered.contains("invisible expansion is."));
        assert!(!rendered.contains("## Budget omissions"));
        assert!(!rendered.contains("Output truncated"));
    }

    #[test]
    fn recent_commits_render_capped_with_oid_and_summary() {
        use crate::git::RecentCommit;
        let mut packet = packet();
        packet.git.recent_commits = (0..7)
            .map(|i| RecentCommit {
                oid: format!("oid{i}"),
                summary: format!("commit {i}"),
            })
            .collect();
        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("## Recent commits"));
        assert!(rendered.contains("- oid0 commit 0"));
        // Capped at RECENT_COMMITS_SHOWN (5): the 6th and 7th are omitted.
        assert!(rendered.contains("- oid4 commit 4"));
        assert!(!rendered.contains("oid5"));
        assert!(!rendered.contains("oid6"));
    }

    #[test]
    fn unset_identity_fields_render_fillable_hint() {
        let mut packet = packet();
        packet.repo.role = None;
        packet.repo.not_roles = Vec::new();
        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("- role: (unset — add to .toimija/repo.yaml)"));
        assert!(rendered.contains("- not: (unset — add to .toimija/repo.yaml)"));
    }

    #[test]
    fn recent_commits_absent_renders_unavailable() {
        // The fixture has no commits.
        let rendered = render_context_markdown(&packet(), 4000);
        assert!(rendered.contains("## Recent commits\n- none"));
    }

    /// The Markdown counts and lists are the repository's work, as `dirty`
    /// is: Toimija's own files (listed by Git where they are not ignored) and
    /// `.sykli/` are counted apart, never beside a `dirty: false`
    /// as if they were work. The JSON keeps every path Git reported.
    #[test]
    fn generated_paths_are_counted_apart_from_the_work() {
        let mut packet = packet();
        packet.git.untracked_files = vec![
            PathBuf::from(".sykli/receipt.json"),
            PathBuf::from(".toimija/tmp/.gitignore"),
            PathBuf::from(".toimija/sessions/1-1/session.json"),
        ];
        packet.git.unstaged_files = vec![ChangedFile {
            path: PathBuf::from(".toimija/repo.yaml"),
            original_path: None,
            similarity: None,
            status: ChangeStatus::Modified,
            index_entry: None,
        }];
        packet.git.dirty = true;
        for for_diff in [false, true] {
            packet.for_diff = for_diff;
            let rendered = render_context_markdown(&packet, 8000);
            assert!(
                rendered.contains("- untracked: 0 (+3 generated, not counted)\n"),
                "{rendered}"
            );
            assert!(rendered.contains("- unstaged: 1\n"), "{rendered}");
            let untracked = rendered.split("### Untracked\n").nth(1).unwrap();
            let untracked = untracked.split("###").next().unwrap();
            assert_eq!(
                untracked,
                "- none\n- 3 generated, not counted: Toimija's own files and `.sykli/` \
                 (the JSON lists them)\n",
                "{rendered}"
            );
            assert!(
                rendered.contains("- modified .toimija/repo.yaml\n"),
                "{rendered}"
            );
        }
    }

    #[test]
    fn long_lists_are_capped_with_honest_remaining_count() {
        let mut packet = packet();
        packet.git.untracked_files = (0..(MAX_LIST_SHOWN + 3))
            .map(|index| PathBuf::from(format!("changed_{index:02}.txt")))
            .collect();

        let rendered = render_context_markdown(&packet, 4000);

        assert!(rendered.contains("- changed_00.txt"));
        assert!(rendered.contains("- changed_24.txt"));
        assert!(!rendered.contains("- changed_25.txt"));
        assert!(rendered.contains("- ... and 3 more (truncated)"));
    }

    #[test]
    fn markdown_read_first_lists_configured_docs_then_changed_files_and_tests() {
        let mut packet = packet();
        packet.changed_surface = vec![PathBuf::from("src/lib.rs"), PathBuf::from("tests/lib.rs")];
        packet.read_first = vec![
            crate::context::ReadFirstEntry {
                path: PathBuf::from("src/lib.rs"),
                reason: "changed".to_string(),
            },
            crate::context::ReadFirstEntry {
                path: PathBuf::from("tests/lib.rs"),
                reason: "matching test heuristic".to_string(),
            },
            crate::context::ReadFirstEntry {
                path: PathBuf::from("docs/architecture.md"),
                reason: "repo config".to_string(),
            },
            crate::context::ReadFirstEntry {
                path: PathBuf::from("README.md"),
                reason: "important doc".to_string(),
            },
        ];

        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("## Read first"));
        assert!(rendered.contains("- docs/architecture.md (repo config)"));
        assert!(rendered.contains("- README.md (important doc)"));
        assert!(rendered.contains("- src/lib.rs (changed)"));
        assert!(rendered.contains("- tests/lib.rs (matching test heuristic)"));
        // The repository's own entries first, then changed files and their tests.
        let order: Vec<usize> = [
            "- docs/architecture.md (repo config)",
            "- README.md (important doc)",
            "- src/lib.rs (changed)",
            "- tests/lib.rs (matching test heuristic)",
        ]
        .iter()
        .map(|line| rendered.find(line).unwrap())
        .collect();
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{rendered}");
        assert!(rendered.contains("- 2 files — see Read first"));
        assert!(!rendered.contains("  - src/lib.rs"));

        let json = serde_json::to_value(&packet).unwrap();
        assert_eq!(json["changed_surface"].as_array().unwrap().len(), 2);
        assert_eq!(json["read_first"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn every_configured_read_first_entry_renders_even_past_the_cap() {
        let mut packet = packet();
        packet.read_first = (0..(MAX_LIST_SHOWN + 5))
            .map(|index| crate::context::ReadFirstEntry {
                path: PathBuf::from(format!("docs/d{index:02}.md")),
                reason: "repo config".to_string(),
            })
            .chain(std::iter::once(crate::context::ReadFirstEntry {
                path: PathBuf::from("src/lib.rs"),
                reason: "changed".to_string(),
            }))
            .collect();
        let rendered = render_context_markdown(&packet, 100_000);
        assert!(rendered.contains("- docs/d00.md (repo config)"));
        assert!(rendered.contains("- docs/d29.md (repo config)"));
        // No room is left for derived entries, and the count says so.
        assert!(!rendered.contains("- src/lib.rs (changed)"));
        assert!(rendered.contains("- ... and 1 more (truncated)"));
    }

    #[test]
    fn large_worktree_does_not_starve_later_sections_at_default_budget() {
        let mut packet = packet();
        packet.git.untracked_files = (0..500)
            .map(|index| PathBuf::from(format!("file_{index:03}.txt")))
            .collect();
        packet.changed_surface = packet.git.untracked_files.clone();
        packet.read_first = packet
            .changed_surface
            .iter()
            .map(|path| crate::context::ReadFirstEntry {
                path: path.clone(),
                reason: "changed".to_string(),
            })
            .collect();

        let rendered = render_context_markdown(&packet, 4000);

        assert!(rendered.contains("## Read first"));
        assert!(rendered.contains("## Validation plan"));
        assert!(rendered.contains("## Warnings"));
        assert!(rendered.contains("- ... and 475 more (truncated)"));
        assert!(!rendered.contains("Output truncated"));
    }

    #[test]
    fn for_diff_markdown_includes_diff_focus_sections() {
        let mut packet = packet();
        packet.for_diff = true;
        packet.git.branch_files = vec![ChangedFile {
            path: PathBuf::from("src/committed.rs"),
            status: ChangeStatus::Modified,
            index_entry: None,
            original_path: None,
            similarity: None,
        }];
        packet.git.staged_files = vec![ChangedFile {
            path: PathBuf::from("src/staged.rs"),
            status: ChangeStatus::Added,
            index_entry: None,
            original_path: None,
            similarity: None,
        }];
        packet.git.unstaged_files = vec![ChangedFile {
            path: PathBuf::from("src/unstaged.rs"),
            status: ChangeStatus::Deleted,
            index_entry: None,
            original_path: None,
            similarity: None,
        }];
        packet.git.untracked_files = vec![PathBuf::from("notes.txt")];
        packet.git.conflicted_files = vec![PathBuf::from("src/conflict.rs")];

        let rendered = render_context_markdown(&packet, 4000);
        assert!(rendered.contains("## Diff focus"));
        assert!(rendered.contains("### Committed since base"));
        assert!(rendered.contains("- modified src/committed.rs"));
        assert!(rendered.contains("### Staged"));
        assert!(rendered.contains("- added src/staged.rs"));
        assert!(rendered.contains("### Unstaged"));
        assert!(rendered.contains("- deleted src/unstaged.rs"));
        assert!(rendered.contains("### Untracked"));
        assert!(rendered.contains("- notes.txt"));
        assert!(rendered.contains("### Conflicts"));
        assert!(rendered.contains("- src/conflict.rs"));
    }

    #[test]
    fn markdown_context_snapshot_is_stable() {
        let rendered = render_context_markdown(&packet(), 4000);
        let expected = r#"# Toimija Context
- compiled-from: 0 changed file(s), 0 recent commit(s) — reading this replaces that discovery

## Repo
- name: demo
- role: tool
- not: (unset — add to .toimija/repo.yaml)
- kind: Rust

## Languages
- primary: Rust (Cargo.toml at root)
- also present: none

## Workset contract
Work from this packet's Changed surface and Read first; they are your working
set, not a preamble. A session's declared scope is intent, not evidence.
Configured exclusions are do-not-scan. You MAY read outside the
workset when a concrete unresolved dependency requires it — but you MUST
declare the expansion first: `toimija intent "<why>" --scope <path>` (or, if
you are not under a session, state the expansion and its reason in your
visible output). Expansion is never forbidden; invisible expansion is.

## Git
- branch: main
- HEAD: abc
- detached: false
- upstream: unavailable
- ahead/behind: unknown — no upstream and no remote default branch
- merge-base: unavailable
- dirty: false
- staged: 0
- unstaged: 0
- untracked: 0
- conflicts: 0

## Git state
Toimija starts from Git’s state machine: HEAD, index, working tree, branch, and merge-base.

## Branch surface
- unavailable: no merge-base with origin/main

## Read first
- none

## Validation plan
- source: inferred
### Fast
- cargo test --workspace
### Strict
- cargo fmt --check
- cargo clippy --workspace --all-targets -- -D warnings
### Full
- cargo test --workspace
### Privileged
- none
### Notes
- Validation inferred from Rust repo shape, not proven by Sykli

## Warnings
- No upstream detected. Branch divergence is unavailable.

## Configured exclusions
- none

## Changed surface
- source: working tree and index
- files: none

## Recent commits
- none

## Working tree
### Staged
- none
### Unstaged
- none
### Untracked
- none
### Conflicts
- none
"#;
        assert_eq!(rendered, expected);
    }

    #[test]
    fn json_context_snapshot_is_stable() {
        let rendered = serde_json::to_string_pretty(&packet()).unwrap();
        let expected = r#"{
  "schema": "toimija-context.v4",
  "repo": {
    "name": "demo",
    "role": "tool",
    "not_roles": [],
    "important_docs": [],
    "boundaries": []
  },
  "repo_kind": "Rust",
  "secondary_languages": [],
  "git": {
    "repo_root": "/repo",
    "git_dir": null,
    "branch": "main",
    "head_oid": "abc",
    "upstream": null,
    "ahead": null,
    "behind": null,
    "ahead_behind_ref": null,
    "base": null,
    "merge_base": null,
    "detached": false,
    "dirty": false,
    "staged_files": [],
    "unstaged_files": [],
    "untracked_files": [],
    "conflicted_files": [],
    "branch_files": [],
    "branch_diff_coverage": {
      "status": "degraded",
      "reason": "packet predates coverage reporting",
      "source": "unrecorded"
    },
    "recent_commits": []
  },
  "changed_surface": [],
  "changed_surface_source": "working_tree_and_index",
  "read_first": [],
  "safe_to_ignore": [],
  "validation_plan": {
    "source": "inferred",
    "focused": [],
    "fast": [
      "cargo test --workspace"
    ],
    "strict": [
      "cargo fmt --check",
      "cargo clippy --workspace --all-targets -- -D warnings"
    ],
    "full": [
      "cargo test --workspace"
    ],
    "privileged": [],
    "notes": [
      "Validation inferred from Rust repo shape, not proven by Sykli"
    ]
  },
  "warnings": [
    "No upstream detected. Branch divergence is unavailable."
  ],
  "git_operation": {
    "kind": "none"
  },
  "for_diff": false,
  "default_budget": 4000
}"#;
        assert_eq!(rendered, expected);
    }
}
