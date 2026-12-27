//! Declared connections and bounded, read-only dependency evidence.
use super::NotRead;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const COVERAGE: &str = "Dependency coverage is partial: root Cargo manifests and lockfiles, plus literal Git sources in mix.lock and rebar.lock. No build files are executed; runtime connections and nested manifests need declarations.";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredRelationship {
    pub from: String,
    pub to: String,
    pub kind: String,
    /// The files both sides must keep compatible, relative to the workspace
    /// folder.
    #[serde(default)]
    pub contract: Vec<PathBuf>,
}

/// One file of a relationship's contract, and whether it is there now.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Contract {
    pub path: String,
    pub missing: bool,
}

/// A declared contract as it stands on disk. A path that does not exist is
/// kept and marked, never dropped: it is the sign the contract moved.
pub fn contract(root: &Path, declared: &[PathBuf]) -> Vec<Contract> {
    declared
        .iter()
        .map(|path| Contract {
            path: crate::path_codec::display(path),
            missing: !root.join(path).exists(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Relationship {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub basis: &'static str,
    pub source: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contract: Vec<Contract>,
}

pub fn collect(
    root: &Path,
    entries: &[PathBuf],
    declared: &[DeclaredRelationship],
    gaps: &mut Vec<NotRead>,
) -> Vec<Relationship> {
    let mut listed_names = BTreeSet::new();
    let mut repositories = Vec::new();
    // WP-08B WI-6b (Linux CI): how many folder names could not be
    // represented — with any, a declared endpoint's absence cannot be
    // claimed (the name might be that repository under a lossy spelling).
    let mut unrepresentable = 0u32;
    for path in entries
        .iter()
        .filter(|path| fs::symlink_metadata(path.join(".git")).is_ok())
    {
        let Some(name) = path.file_name() else {
            continue;
        };
        let source = crate::path_codec::display(path);
        // WP-08B FS-005 / WI-6b: only a name that can be represented exactly
        // is listed. A lossy name could alias a distinct directory into
        // `listed_names` and so falsely satisfy a declared endpoint.
        let name = match listed_name(name, &source, gaps) {
            Some(name) => name,
            None => {
                unrepresentable += 1;
                continue;
            }
        };
        listed_names.insert(name.clone());
        match path.canonicalize() {
            Ok(root) => repositories.push((name, root)),
            Err(error) => gap(
                gaps,
                &source,
                &format!("cannot resolve repository: {error}"),
            ),
        }
    }
    let mut found = BTreeSet::new();
    for relation in declared {
        if [&relation.from, &relation.to, &relation.kind]
            .iter()
            .any(|v| v.trim().is_empty())
        {
            gap(
                gaps,
                super::WORKSPACE_PATH,
                "relationship from, to and kind must be nonblank",
            );
            continue;
        }
        for endpoint in [&relation.from, &relation.to] {
            if let Some(reason) = endpoint_gap(endpoint, &listed_names, unrepresentable) {
                gap(gaps, super::WORKSPACE_PATH, &reason);
            }
        }
        found.insert(Relationship {
            from: relation.from.clone(),
            to: relation.to.clone(),
            kind: relation.kind.clone(),
            basis: "declared",
            source: super::WORKSPACE_PATH.into(),
            contract: contract(root, &relation.contract),
        });
    }
    for (name, repository) in &repositories {
        for file in ["Cargo.toml", "Cargo.lock", "mix.lock", "rebar.lock"] {
            let source = format!("{name}/{file}");
            let Some(text) = read(&repository.join(file), &source, gaps) else {
                continue;
            };
            let mut add = |target: String, kind: &str| {
                if target != *name {
                    found.insert(Relationship {
                        from: name.clone(),
                        to: target,
                        kind: kind.into(),
                        basis: "inferred",
                        source: source.clone(),
                        contract: Vec::new(),
                    });
                }
            };
            if file == "Cargo.toml" || file == "Cargo.lock" {
                let value: toml::Value = match toml::from_str(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        gap(gaps, &source, &format!("invalid TOML: {}", error.message()));
                        continue;
                    }
                };
                if file == "Cargo.lock" {
                    if let Some(packages) = value.get("package").and_then(toml::Value::as_array) {
                        for package in packages {
                            if let Some(url) = package
                                .get("source")
                                .and_then(toml::Value::as_str)
                                .and_then(|s| s.strip_prefix("git+"))
                                .and_then(|url| public_git_url(url, &source, gaps))
                            {
                                add(url, "locked dependency (may be transitive)");
                            }
                        }
                    }
                } else {
                    cargo_dependencies(
                        &value,
                        repository,
                        &repositories,
                        &source,
                        None,
                        gaps,
                        &mut add,
                    );
                }
            } else {
                match locked_git_sources(&text, if file == "mix.lock" { '#' } else { '%' }) {
                    Ok(urls) => {
                        for url in urls {
                            if let Some(url) = public_git_url(&url, &source, gaps) {
                                add(url, "locked dependency (may be transitive)");
                            }
                        }
                    }
                    Err(reason) => gap(gaps, &source, reason),
                }
            }
        }
        // A dynamic build definition is not read as though it were a data file.
        for (manifest, lock) in [("mix.exs", "mix.lock"), ("rebar.config", "rebar.lock")] {
            if repository.join(manifest).exists() && !repository.join(lock).exists() {
                gap(
                    gaps,
                    &format!("{name}/{manifest}"),
                    &format!("not executed; no {lock} to read Git dependencies from"),
                );
            }
        }
    }
    found.into_iter().collect()
}

/// The name under which a repository is listed for declared-endpoint
/// matching, if it can be represented exactly. A name that is not UTF-8 is a
/// said gap (WP-08B FS-005 / WI-6b): it is returned as `None` and never
/// inserted lossily, where a U+FFFD string could alias a distinct directory
/// and falsely satisfy a declared endpoint.
fn listed_name(name: &std::ffi::OsStr, source: &str, gaps: &mut Vec<NotRead>) -> Option<String> {
    let Some(name) = name.to_str() else {
        gap(
            gaps,
            source,
            "non-UTF-8 repository name; dependencies not inferred",
        );
        return None;
    };
    Some(name.to_owned())
}

/// The gap a declared endpoint raises, if any (WP-08B WI-6b, Linux CI and
/// review round 5 look): a name that is listed raises none; an unlisted name
/// is genuinely "not present" — unless it carries the replacement character
/// and some folder name could not be represented, in which case it might be
/// that repository under a lossy spelling (lossy decoding always introduces
/// U+FFFD, so only such endpoints can be) and the gap says unmatched, never
/// "not present".
fn endpoint_gap(
    endpoint: &str,
    listed_names: &BTreeSet<String>,
    unrepresentable: u32,
) -> Option<String> {
    if listed_names.contains(endpoint) {
        return None;
    }
    if unrepresentable > 0 && endpoint.contains('\u{FFFD}') {
        Some(format!(
            "declared repository {endpoint:?} could not be matched: a repository name in the folder could not be represented"
        ))
    } else {
        Some(format!("declared repository {endpoint:?} is not present"))
    }
}

fn gap(gaps: &mut Vec<NotRead>, source: &str, reason: &str) {
    gaps.push(NotRead {
        what: format!("dependencies: {source}"),
        reason: reason.into(),
    });
}

/// One declared file, read through the shared bounded, no-follow read
/// ([`crate::bounded`]): a link is refused, never followed, and no read is
/// unbounded. An absent file is quiet; a refused one is named as a gap.
fn read(path: &Path, source: &str, gaps: &mut Vec<NotRead>) -> Option<String> {
    match crate::bounded::read(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            gap(gaps, source, &error.to_string());
            None
        }
    }
}

fn cargo_dependencies(
    value: &toml::Value,
    repository: &Path,
    repositories: &[(String, PathBuf)],
    source: &str,
    candidate: Option<&str>,
    gaps: &mut Vec<NotRead>,
    add: &mut impl FnMut(String, &str),
) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = value.get(section).and_then(toml::Value::as_table) {
            for (name, dependency) in deps {
                if let Some(url) = dependency
                    .get("git")
                    .and_then(toml::Value::as_str)
                    .and_then(|url| public_git_url(url, source, gaps))
                {
                    add(url, candidate.unwrap_or(section));
                }
                if let Some(path) = dependency.get("path").and_then(toml::Value::as_str) {
                    match repository.join(path).canonicalize() {
                        Ok(path) => {
                            if let Some((name, _)) = repositories
                                .iter()
                                .filter(|(_, root)| path.starts_with(root))
                                .max_by_key(|(_, root)| root.components().count())
                            {
                                add(name.clone(), candidate.unwrap_or(section));
                            } else {
                                gap(
                                    gaps,
                                    source,
                                    &format!(
                                        "path dependency {name:?} is outside the listed repositories"
                                    ),
                                );
                            }
                        }
                        Err(error) => gap(
                            gaps,
                            source,
                            &format!("path dependency {name:?} cannot be resolved: {error}"),
                        ),
                    }
                }
            }
        }
    }
    if let Some(workspace) = value.get("workspace") {
        cargo_dependencies(
            workspace,
            repository,
            repositories,
            source,
            Some("workspace dependency candidate (may be unused)"),
            gaps,
            add,
        );
    }
    if let Some(targets) = value.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            cargo_dependencies(
                target,
                repository,
                repositories,
                source,
                candidate,
                gaps,
                add,
            );
        }
    }
    if let Some(patches) = value.get("patch").and_then(toml::Value::as_table) {
        for patch in patches.values() {
            let mut table = toml::map::Map::new();
            table.insert("dependencies".into(), patch.clone());
            cargo_dependencies(
                &toml::Value::Table(table),
                repository,
                repositories,
                source,
                Some("patch candidate (may be unused)"),
                gaps,
                add,
            );
        }
    }
}

/// URL identity only: credentials, revision selectors and fragments are not
/// needed to describe a repository connection and must not enter the packet.
fn public_git_url(raw: &str, source: &str, gaps: &mut Vec<NotRead>) -> Option<String> {
    let ambiguous_userinfo = raw
        .split_once("://")
        .and_then(|(_, rest)| rest.rsplit_once('@'))
        .is_some_and(|(prefix, _)| prefix.contains(['/', '?', '#']));
    let url = raw.split(['?', '#']).next().unwrap_or(raw);
    if let Some((scheme, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or(authority);
        // An unencoded delimiter in userinfo can make a password look like
        // a path or port. Do not echo ambiguous values, even in the gap.
        let invalid_port = !host.starts_with('[')
            && host.rsplit_once(':').is_some_and(|(_, port)| {
                port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit())
            });
        if ambiguous_userinfo || invalid_port {
            gap(
                gaps,
                source,
                "ambiguous or malformed Git URL; not displayed",
            );
            return None;
        }
        Some(format!("{scheme}://{host}/{path}"))
    } else if let Some((_, host_path)) = raw.rsplit_once('@') {
        Some(
            host_path
                .split(['?', '#'])
                .next()
                .unwrap_or(host_path)
                .into(),
        )
    } else {
        Some(url.into())
    }
}

/// Only literal `{git, "url", ...}` / `{:git, "url", ...}` lock entries.
/// Tokenizing keeps comments and quoted examples from becoming connections.
/// This is not an Elixir/Erlang evaluator or a claim to parse the whole file.
fn locked_git_sources(text: &str, comment: char) -> Result<Vec<String>, &'static str> {
    #[derive(PartialEq)]
    enum Token {
        Word(String),
        Text(String),
        Mark(char),
    }
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == comment {
            for c in chars.by_ref() {
                if c == '\n' {
                    break;
                }
            }
        } else if c == '"' || c == '\'' {
            let mut value = String::new();
            let mut closed = false;
            while let Some(next) = chars.next() {
                if next == c {
                    closed = true;
                    break;
                }
                if next == '\\' {
                    value.push(chars.next().ok_or("unfinished quoted lock value")?);
                } else {
                    value.push(next);
                }
            }
            if !closed {
                return Err("unfinished quoted lock value");
            }
            tokens.push(Token::Text(value));
        } else if c.is_ascii_alphanumeric() || c == '_' {
            let mut word = String::from(c);
            while chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                word.push(chars.next().unwrap());
            }
            tokens.push(Token::Word(word));
        } else if !c.is_whitespace() {
            tokens.push(Token::Mark(c));
        }
    }
    // Keep matching delimiters so a complete URL in a truncated file does
    // not become a claim that the dependency was successfully locked.
    let mut stack = Vec::new();
    let mut ends = vec![0; tokens.len()];
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Mark(open @ ('{' | '[' | '(')) => stack.push((i, *open)),
            Token::Mark(close @ ('}' | ']' | ')')) => {
                let Some((start, open)) = stack.pop() else {
                    return Err("unmatched closing delimiter in lockfile");
                };
                if !matches!((open, close), ('{', '}') | ('[', ']') | ('(', ')')) {
                    return Err("mismatched delimiters in lockfile");
                }
                ends[start] = i;
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("unfinished container in lockfile");
    }
    let mut urls = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if *token != Token::Mark('{') {
            continue;
        }
        let start = i + 1 + usize::from(tokens.get(i + 1) == Some(&Token::Mark(':')));
        // Rebar's alternate Git source, not a Mix package named `git_*`.
        if comment == '%' && tokens.get(start) == Some(&Token::Word("git_subdir".into())) {
            return Err("unsupported Git lock source");
        }
        if tokens.get(start) == Some(&Token::Word("git".into())) {
            let mut fields = Vec::new();
            let mut begin = i + 1;
            let mut at = begin;
            while at < ends[i] {
                if ends[at] > at {
                    at = ends[at] + 1;
                } else if tokens[at] == Token::Mark(',') {
                    fields.push(&tokens[begin..at]);
                    begin = at + 1;
                    at += 1;
                } else {
                    at += 1;
                }
            }
            fields.push(&tokens[begin..ends[i]]);
            // A Hex dependency can itself be named `git`; its third field
            // is package options, not a source revision.
            if comment == '#'
                && fields.len() == 3
                && fields[2].first() == Some(&Token::Mark('['))
                && fields[2].last() == Some(&Token::Mark(']'))
                && fields[2].windows(4).any(|part| {
                    matches!(part, [Token::Word(key), Token::Mark(':'), Token::Mark(':'), Token::Word(_)] if key == "hex")
                })
            {
                continue;
            }
            let expected = if comment == '#' { 4 } else { 3 };
            if fields.len() != expected || fields.iter().any(|field| field.is_empty()) {
                return Err("incomplete or malformed Git tuple in lockfile");
            }
            let [Token::Text(url)] = fields[1] else {
                return Err("Git source is not a literal URL");
            };
            let revision = if comment == '#' {
                matches!(fields[2], [Token::Text(value)] if !value.is_empty())
                    && fields[3].first() == Some(&Token::Mark('['))
                    && fields[3].last() == Some(&Token::Mark(']'))
            } else {
                matches!(fields[2], [Token::Mark('{'), Token::Word(kind), Token::Mark(','), Token::Text(value), Token::Mark('}')]
                    if matches!(kind.as_str(), "ref" | "tag" | "branch") && !value.is_empty())
            };
            if !revision || url.is_empty() {
                return Err("Git tuple lacks a literal revision or valid options");
            }
            if url.contains("#{") {
                return Err("interpolated Git source is not a literal dependency");
            }
            urls.push(url.clone());
        }
    }
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WP-08B WI-6b (Linux CI, review round 5 look): a declared endpoint
    /// that matches no listed name is "not present" unless it carries the
    /// replacement character while a folder name is unrepresentable — only
    /// then could it be a lossy spelling of that repository. The
    /// U+FFFD-condition removed, the ASCII case goes red.
    #[test]
    fn an_unmatched_endpoint_is_not_present_only_when_nothing_is_unrepresentable() {
        let listed = BTreeSet::from(["app".to_string()]);
        assert_eq!(endpoint_gap("app", &listed, 0), None);
        assert_eq!(
            endpoint_gap("gone", &listed, 0).as_deref(),
            Some("declared repository \"gone\" is not present")
        );
        // An ASCII endpoint cannot be a lossy spelling of an unrepresentable
        // name (lossy decoding always introduces U+FFFD): still not present.
        assert_eq!(
            endpoint_gap("gone", &listed, 1).as_deref(),
            Some("declared repository \"gone\" is not present")
        );
        let reason = endpoint_gap("odd\u{FFFD}", &listed, 1).expect("a gap");
        assert!(reason.contains("could not be matched"), "{reason}");
        assert!(!reason.contains("not present"), "{reason}");
    }

    /// WP-08B FS-005 / WI-6b (#324): a repository name that is not UTF-8 is a
    /// said gap, never inserted lossily into `listed_names`, where a U+FFFD
    /// string could alias a distinct directory and falsely satisfy a declared
    /// endpoint. The strictness removed, the lossy alias is returned and this
    /// test goes red.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_repository_name_is_a_gap_never_a_lossy_listed_name() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let mut gaps = Vec::new();
        // A UTF-8 name is listed as itself, with no gap.
        assert_eq!(
            listed_name(OsStr::new("toimija"), "ws/toimija", &mut gaps).as_deref(),
            Some("toimija")
        );
        assert!(gaps.is_empty(), "{gaps:?}");

        // A non-UTF-8 name is a said gap, not a lossy listed name.
        let bad = OsStr::from_bytes(b"bad\xffname");
        assert!(bad.to_str().is_none(), "fixture must be non-UTF-8");
        assert_eq!(
            listed_name(bad, "ws/bad", &mut gaps),
            None,
            "a non-UTF-8 name must not be listed, even lossily"
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].reason.contains("non-UTF-8"), "{:?}", gaps[0].reason);

        // Two distinct non-UTF-8 names must not alias to one listed name:
        // both are refused, so neither can satisfy a declared endpoint.
        let other = OsStr::from_bytes(b"bad\xfename");
        let mut gaps2 = Vec::new();
        assert_eq!(listed_name(other, "ws/other", &mut gaps2), None);
        assert_eq!(gaps2.len(), 1, "{gaps2:?}");
    }
}
