//! The landing workflow a repository declares in `sykli.json` (`land`): what
//! a push to its default branch needs beyond its proof. sykli enforces it with
//! its pre-push hook; Toimija only reads the file and says what it declares,
//! and which of the paths it already knows changed a `land.person` pattern
//! covers.
//!
//! A pattern is read exactly as sykli documents it: a path from the
//! repository's root, its segments separated by `/`. `*` matches any
//! characters within one segment, a leading dot included; `**` as a whole
//! segment matches any number of segments, none included; every other
//! character matches itself, case included. A pattern covers what it matches
//! and everything under it. What other glob dialects give a meaning (`?`,
//! `[`, `]`, `{`, `}`, `\`, a leading `!`), an empty pattern, a leading or
//! trailing `/`, an empty, `.` or `..` segment and `**` inside a segment are
//! refused, as sykli refuses them: such a workflow is unreadable, never
//! guessed at.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One `land.person` pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// `**`: any number of whole segments.
    Any,
    /// One segment, where `*` matches any characters.
    Glob(String),
}

/// Characters other glob dialects give a meaning this one does not have.
const NOT_SPECIAL: [char; 6] = ['?', '[', ']', '{', '}', '\\'];

/// The pattern `text` writes, or why sykli would refuse it.
pub fn pattern(text: &str) -> Result<Pattern, String> {
    if text.is_empty() {
        return Err("is empty".into());
    }
    if text.starts_with('/') {
        return Err("has a leading /".into());
    }
    if text.ends_with('/') {
        return Err("has a trailing /".into());
    }
    if text.starts_with('!') {
        return Err("starts with !, and there is no negation".into());
    }
    if let Some(special) = text.chars().find(|c| NOT_SPECIAL.contains(c)) {
        return Err(format!(
            "uses `{special}`, which means nothing here: only `*` and `**` are special"
        ));
    }
    let mut segments = Vec::new();
    for segment in text.split('/') {
        match segment {
            "" => return Err("has an empty segment (//)".into()),
            "." | ".." => return Err("has a `.` or `..` segment".into()),
            "**" => {
                // `**/**` matches what `**` does.
                if segments.last() != Some(&Segment::Any) {
                    segments.push(Segment::Any);
                }
            }
            _ if segment.contains("**") => {
                return Err("uses ** inside a segment".into());
            }
            _ => segments.push(Segment::Glob(segment.to_string())),
        }
    }
    Ok(Pattern { segments })
}

impl Pattern {
    /// Whether `path` (from the repository's root, `/`-separated) is one the
    /// pattern matches, or is under one: whether it matches some leading
    /// run of the path's segments. Worked out segment by segment, so a
    /// pattern with many `**` costs no more than its segments times the
    /// path's.
    pub fn covers(&self, path: &Path) -> bool {
        let bytes = crate::path_codec::bytes(path);
        let parts: Vec<&[u8]> = bytes.split(|byte| *byte == b'/').collect();
        // `reached[j]`: the segments read so far match the first `j` parts.
        let mut reached = vec![false; parts.len() + 1];
        reached[0] = true;
        for segment in &self.segments {
            reached = match segment {
                // Any number of whole segments: from anywhere reached, on.
                Segment::Any => {
                    let mut any = false;
                    reached
                        .iter()
                        .map(|&at| {
                            any |= at;
                            any
                        })
                        .collect()
                }
                Segment::Glob(glob) => std::iter::once(false)
                    .chain(
                        parts
                            .iter()
                            .enumerate()
                            .map(|(j, part)| reached[j] && wildcard(glob.as_bytes(), part)),
                    )
                    .collect(),
            };
        }
        // A pattern is never empty, so matching no part at all covers nothing.
        reached.iter().skip(1).any(|&at| at)
    }
}

/// Whether `text` (one segment) matches `glob`, where `*` matches any run of
/// bytes and every other byte itself.
fn wildcard(glob: &[u8], text: &[u8]) -> bool {
    let (mut g, mut t) = (0, 0);
    // The last `*` seen, and where in `text` it is matched up to.
    let mut star = None;
    while t < text.len() {
        if glob.get(g) == Some(&b'*') {
            star = Some((g, t));
            g += 1;
        } else if glob.get(g) == Some(&text[t]) {
            g += 1;
            t += 1;
        } else if let Some((at, upto)) = star {
            g = at + 1;
            t = upto + 1;
            star = Some((at, upto + 1));
        } else {
            return false;
        }
    }
    glob[g..].iter().all(|byte| *byte == b'*')
}

/// Where a contract's raw JSON names `land`, or a key inside it, more than
/// once: JSON readers keep the last of a repeated key silently, so which
/// landing workflow is meant is then not clear. `None` where neither is
/// repeated, or the document is not an object (said elsewhere).
pub fn named_twice(raw: &[u8]) -> Option<String> {
    use serde::de::{Deserializer as _, IgnoredAny, MapAccess, Visitor};
    use std::fmt;

    /// The top level: how often `land` is named, and what inside it twice.
    struct Top;
    impl<'de> Visitor<'de> for Top {
        type Value = Option<String>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let (mut lands, mut inside) = (0, None);
            while let Some(key) = map.next_key::<String>()? {
                if key == "land" {
                    lands += 1;
                    let repeated = map.next_value::<Keys>()?.0;
                    inside = inside.or(repeated);
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(if lands > 1 {
                Some("names `land` twice".to_string())
            } else {
                inside.map(|key| format!("names `{key}` twice in land"))
            })
        }
    }

    /// Any value: for an object, the first key it names twice.
    struct Keys(Option<String>);
    impl<'de> Deserialize<'de> for Keys {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_any(KeysVisitor)
        }
    }
    struct KeysVisitor;
    impl<'de> Visitor<'de> for KeysVisitor {
        type Value = Keys;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Keys, A::Error> {
            let (mut seen, mut repeated) = (std::collections::BTreeSet::new(), None);
            while let Some(key) = map.next_key::<String>()? {
                map.next_value::<IgnoredAny>()?;
                if !seen.insert(key.clone()) && repeated.is_none() {
                    repeated = Some(key);
                }
            }
            Ok(Keys(repeated))
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Keys, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(Keys(None))
        }
        fn visit_bool<E>(self, _: bool) -> Result<Keys, E> {
            Ok(Keys(None))
        }
        fn visit_i64<E>(self, _: i64) -> Result<Keys, E> {
            Ok(Keys(None))
        }
        fn visit_u64<E>(self, _: u64) -> Result<Keys, E> {
            Ok(Keys(None))
        }
        fn visit_f64<E>(self, _: f64) -> Result<Keys, E> {
            Ok(Keys(None))
        }
        fn visit_str<E>(self, _: &str) -> Result<Keys, E> {
            Ok(Keys(None))
        }
        fn visit_unit<E>(self) -> Result<Keys, E> {
            Ok(Keys(None))
        }
    }

    serde_json::Deserializer::from_slice(raw)
        .deserialize_map(Top)
        .ok()
        .flatten()
}

/// A note where `changed`, the paths the working copy and its branch change
/// that are known (a rename by both its paths), include the contract: a
/// change to it, a rename or removal included, may change what its `land`
/// means, which waits for a person too. Only sykli, which reads the base's,
/// can say whether it does.
pub fn contract_changed(changed: &[PathBuf]) -> Option<String> {
    let contract = crate::validate::SYKLI_CONTRACT;
    changed.iter().any(|path| path == Path::new(contract)).then(|| {
        format!(
            "{contract} is changed here (edited, renamed or deleted): a change to what its land \
             means waits for a person's sykli approve too; sykli status says whether this one \
             does."
        )
    })
}

/// Whether a push to the default branch needs a `sykli review`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Review {
    /// sykli's default, as without `land`.
    #[default]
    Required,
    Off,
}

/// The landing workflow a repository's `sykli.json` declares, as the
/// packet shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Landing {
    /// Whether the contract has a `land` object. Without one sykli asks what
    /// it always has: the proof and a review.
    pub declared: bool,
    /// Whether a review is asked; null where the workflow cannot be read.
    pub review: Option<Review>,
    /// The `land.person` patterns, as written.
    pub person: Vec<String>,
    /// The paths this working copy and its branch change that a `person`
    /// pattern covers, each as the packet writes a path; null where those
    /// changes are not all known, or the workflow cannot be read.
    #[serde(default, with = "crate::path_codec::option_vec")]
    pub touched: Option<Vec<PathBuf>>,
    /// Why the workflow cannot be read, and nothing else here is claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<String>,
}

/// `land` exactly as sykli reads it: unknown keys and an unknown `review`
/// are errors, never ignored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
    #[serde(default)]
    review: Review,
    #[serde(default)]
    person: Vec<String>,
}

impl Landing {
    /// A workflow that cannot be read, and why.
    pub fn unreadable(why: String) -> Self {
        Self {
            declared: false,
            review: None,
            person: Vec::new(),
            touched: None,
            unreadable: Some(why),
        }
    }

    /// The workflow a contract's `land` declares: `None` where the contract
    /// has no `land` key.
    pub fn read(land: Option<&serde_json::Value>) -> Self {
        let Some(land) = land else {
            return Self {
                declared: false,
                review: Some(Review::Required),
                person: Vec::new(),
                touched: None,
                unreadable: None,
            };
        };
        if !land.is_object() {
            return Self::unreadable("land must be an object".to_string());
        }
        let declared = match Declared::deserialize(land) {
            Ok(declared) => declared,
            Err(error) => return Self::unreadable(format!("land: {error}")),
        };
        for text in &declared.person {
            if let Err(error) = pattern(text) {
                return Self::unreadable(format!("land.person pattern {text:?} {error}"));
            }
        }
        Self {
            declared: true,
            review: Some(declared.review),
            person: declared.person,
            touched: None,
            unreadable: None,
        }
    }

    /// Say which of the changed paths wait for a person. `changed` is every
    /// path the working copy and its branch change that is known, from the
    /// repository's root; `missing` says why it is not all of them, where it
    /// is not. Returns the notes that go with the answer.
    pub fn judge(&mut self, changed: Vec<PathBuf>, missing: Option<String>) -> Vec<String> {
        if self.unreadable.is_some() {
            return Vec::new();
        }
        let mut notes = Vec::new();
        if self.declared {
            notes.push(
                "Landing as this working copy's sykli.json declares it (sykli plan --land); \
                 sykli's pre-push hook also applies the base's land, and sykli status says \
                 what it asks of each branch."
                    .to_string(),
            );
        }
        if let Some(why) = missing {
            // Nothing can be covered where there is no pattern.
            self.touched = self.person.is_empty().then(Vec::new);
            if !self.person.is_empty() {
                notes.push(format!(
                    "Which changed paths wait for a person is unknown: {why}."
                ));
            }
            return notes;
        }
        let patterns: Vec<Pattern> = self
            .person
            .iter()
            .filter_map(|text| pattern(text).ok())
            .collect();
        let mut touched: Vec<PathBuf> = changed
            .into_iter()
            .filter(|path| patterns.iter().any(|pattern| pattern.covers(path)))
            .collect();
        touched.sort();
        touched.dedup();
        self.touched = Some(touched);
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(land: &str) -> Landing {
        Landing::read(Some(&serde_json::from_str(land).unwrap()))
    }

    #[test]
    fn a_contract_without_land_asks_for_the_proof_and_a_review() {
        let landing = Landing::read(None);
        assert!(!landing.declared);
        assert_eq!(landing.review, Some(Review::Required));
        assert!(landing.person.is_empty());
        assert_eq!(landing.unreadable, None);

        let empty = read("{}");
        assert!(empty.declared);
        assert_eq!(empty.review, Some(Review::Required));
        assert!(empty.person.is_empty());

        let declared = read(r#"{"review": "off", "person": ["AGENTS.md", ".github/**"]}"#);
        assert_eq!(declared.review, Some(Review::Off));
        assert_eq!(declared.person, ["AGENTS.md", ".github/**"]);
        assert_eq!(declared.unreadable, None);
    }

    /// A `land` sykli refuses is unreadable, with why: never read as no
    /// person paths.
    #[test]
    fn a_land_sykli_refuses_is_unreadable_never_empty() {
        for (land, said) in [
            ("null", "must be an object"),
            ("[]", "must be an object"),
            (r#""AGENTS.md""#, "must be an object"),
            (r#"{"review": "sometimes"}"#, "sometimes"),
            (r#"{"review": true}"#, "land"),
            (r#"{"reviews": "off"}"#, "reviews"),
            (r#"{"person": "AGENTS.md"}"#, "land"),
            (r#"{"person": [1]}"#, "land"),
            (
                r#"{"person": ["AGENTS.md", "docs/"]}"#,
                "land.person pattern \"docs/\" has a trailing /",
            ),
        ] {
            let landing = read(land);
            let why = landing
                .unreadable
                .as_deref()
                .unwrap_or_else(|| panic!("{land} was read: {landing:?}"));
            assert!(why.contains(said), "{land}: {why}");
            assert_eq!(landing.review, None, "{land}");
            assert!(landing.person.is_empty(), "{land}");
            assert_eq!(landing.touched, None, "{land}");
        }
    }

    #[test]
    fn the_changed_paths_a_person_pattern_covers_wait_for_a_person() {
        let mut landing = read(r#"{"person": ["AGENTS.md", ".github/**", "src/*.rs"]}"#);
        let notes = landing.judge(
            vec![
                "src/lib.rs".into(),
                "AGENTS.md".into(),
                "src/a/b.rs".into(),
                ".github/workflows/ci.yml".into(),
                "README.md".into(),
                "AGENTS.md".into(),
            ],
            None,
        );
        assert_eq!(
            landing.touched.as_deref(),
            Some(
                &[
                    PathBuf::from(".github/workflows/ci.yml"),
                    PathBuf::from("AGENTS.md"),
                    PathBuf::from("src/lib.rs"),
                ][..]
            )
        );
        assert!(
            notes
                .iter()
                .all(|note| !note.contains("sykli.json is changed")),
            "{notes:?}"
        );

        let mut none = landing.clone();
        none.judge(vec!["README.md".into()], None);
        assert_eq!(none.touched.as_deref(), Some(&[][..]));
    }

    /// What is not known stays unknown: no touched paths are claimed, and a
    /// note says why.
    #[test]
    fn changes_not_all_known_leave_what_waits_unknown() {
        let mut landing = read(r#"{"person": ["AGENTS.md"]}"#);
        let notes = landing.judge(vec!["README.md".into()], Some("no merge-base".into()));
        assert_eq!(landing.touched, None);
        assert!(
            notes
                .iter()
                .any(|note| note.contains("unknown") && note.contains("no merge-base")),
            "{notes:?}"
        );

        // With no person pattern nothing can be covered, whatever changed.
        let mut plain = Landing::read(None);
        plain.judge(Vec::new(), Some("no merge-base".into()));
        assert_eq!(plain.touched.as_deref(), Some(&[][..]));

        // An unreadable workflow claims nothing.
        let mut unreadable = read(r#"{"person": ["docs/"]}"#);
        unreadable.judge(vec!["docs/a.md".into()], None);
        assert_eq!(unreadable.touched, None);
    }

    /// A change to the contract may change what `land` means, which waits
    /// for a person too; only sykli, which reads the base's, can say.
    #[test]
    fn a_changed_contract_is_named_as_a_change_that_may_wait() {
        let note = contract_changed(&["README.md".into(), "sykli.json".into()])
            .expect("the contract is among the changes");
        assert!(
            note.contains("sykli.json is changed") && note.contains("sykli status"),
            "{note}"
        );
        assert_eq!(contract_changed(&["docs/sykli.json".into()]), None);
        assert_eq!(contract_changed(&[]), None);
    }

    /// A path is matched and kept by its bytes, never a lossy UTF-8 reading
    /// of them: one that is not UTF-8 is reported as it is, and a pattern
    /// naming the replacement character never matches a byte that stood
    /// for it.
    #[cfg(unix)]
    #[test]
    fn paths_are_matched_and_kept_by_their_bytes() {
        use std::os::unix::ffi::OsStrExt as _;
        let raw = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"docs/\xff.md"));
        let mut landing = read(r#"{"person": ["docs/**"]}"#);
        landing.judge(vec![raw.clone()], None);
        assert_eq!(landing.touched, Some(vec![raw.clone()]));
        let json = serde_json::to_value(&landing).unwrap();
        assert_eq!(
            json["touched"],
            serde_json::json!([{"bytes_hex": "646f63732fff2e6d64"}])
        );
        let back: Landing = serde_json::from_value(json).unwrap();
        assert_eq!(back.touched, Some(vec![raw.clone()]));

        let mut literal = read("{\"person\": [\"docs/\u{FFFD}.md\"]}");
        literal.judge(vec![raw], None);
        assert_eq!(literal.touched, Some(Vec::new()));
    }

    /// sykli's own examples (its reference and its tests), with the answers
    /// sykli gives.
    #[test]
    fn a_pattern_covers_what_it_matches_and_everything_under_it() {
        for (text, path, covered) in [
            ("AGENTS.md", "AGENTS.md", true),
            ("AGENTS.md", "docs/AGENTS.md", false),
            ("AGENTS.md", "AGENTS.md.bak", false),
            ("AGENTS.md", "agents.md", false),
            (".github", ".github/workflows/ci.yml", true),
            (".github", ".githubx", false),
            (".github/**", ".github/workflows/ci.yml", true),
            (".github/**", ".github", true),
            (".github/**", ".githubx/a.yml", false),
            ("src/*.rs", "src/hook.rs", true),
            ("src/*.rs", "src/.x.rs", true),
            ("src/*.rs", "src/.hidden.rs", true),
            ("src/*.rs", "src/a/b.rs", false),
            ("src/*.rs", "src/hook.rsx", false),
            ("src/*.rs", "hook.rs", false),
            ("src/review*", "src/review.rs", true),
            ("src/review*", "src/reviews/x.rs", true),
            ("src/review*", "src/hook.rs", false),
            ("**/AGENTS.md", "AGENTS.md", true),
            ("**/AGENTS.md", "a/b/AGENTS.md", true),
            ("**/AGENTS.md", "a/b/AGENTS.mdx", false),
            ("docs/**/*.md", "docs/a.md", true),
            ("docs/**/*.md", "docs/x/y/a.md", true),
            ("docs/**/*.md", "docs/x/y/a.txt", false),
            ("docs/**/*.md", "other/a.md", false),
            ("src/**/mod.rs", "src/mod.rs", true),
            ("a*b*c", "aXbYc", true),
            ("a*b*c", "abc", true),
            ("a*b*c", "aXcYb", false),
            ("*", "anything/at/all", true),
            ("**", "anything/at/all", true),
            ("**/**", "anything/at/all", true),
            ("*.md", "README.md", true),
            ("*.md", "docs/README.md", false),
            ("dir with space/f", "dir with space/f", true),
        ] {
            let pattern = pattern(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(
                pattern.covers(Path::new(path)),
                covered,
                "{text:?} covers {path:?}"
            );
        }
    }

    /// A valid pattern with many `**` segments matches a deep path that
    /// it does not cover in time linear in its segments and the path's,
    /// never by trying every way to split the path: the packet never stalls
    /// on one.
    #[test]
    fn many_double_stars_never_stall_on_a_deep_path() {
        let pattern = pattern("**/a/**/a/**/a/**/a/**/a/**/b").unwrap();
        let path = format!("{}/c", vec!["a"; 48].join("/"));
        let started = std::time::Instant::now();
        assert!(!pattern.covers(Path::new(&path)));
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(1), "took {took:?}");
    }

    /// The rule read the plain way, as sykli's own matcher does: try every
    /// leading run of the path, and every number of segments for a `**`.
    fn covers_plainly(pattern: &Pattern, path: &str) -> bool {
        fn matches(pattern: &[Segment], path: &[&str]) -> bool {
            match pattern.split_first() {
                None => path.is_empty(),
                Some((Segment::Any, rest)) => {
                    (0..=path.len()).any(|skip| matches(rest, &path[skip..]))
                }
                Some((Segment::Glob(glob), rest)) => {
                    path.split_first().is_some_and(|(first, tail)| {
                        wildcard(glob.as_bytes(), first.as_bytes()) && matches(rest, tail)
                    })
                }
            }
        }
        let parts = path.split('/').collect::<Vec<_>>();
        (1..=parts.len()).any(|leading| matches(&pattern.segments, &parts[..leading]))
    }

    /// Every pattern of up to four segments, against every path of up to
    /// four, gives the answer the plain reading gives.
    #[test]
    fn the_linear_match_answers_as_the_plain_reading_does() {
        fn every(of: &[&str], most: usize) -> Vec<String> {
            let mut all: Vec<String> = of.iter().map(|one| one.to_string()).collect();
            let mut last = all.clone();
            for _ in 1..most {
                last = last
                    .iter()
                    .flat_map(|before| of.iter().map(move |one| format!("{before}/{one}")))
                    .collect();
                all.extend(last.iter().cloned());
            }
            all
        }
        let paths = every(&["a", "b", "ab"], 4);
        let mut compared = 0;
        for text in every(&["**", "*", "a", "a*", "*b", "b"], 4) {
            let pattern = pattern(&text).unwrap();
            for path in &paths {
                assert_eq!(
                    pattern.covers(Path::new(path)),
                    covers_plainly(&pattern, path),
                    "{text:?} covers {path:?}"
                );
                compared += 1;
            }
        }
        assert_eq!(compared, 1554 * 120);
    }

    /// What sykli refuses is refused here, with why, never taken literally.
    #[test]
    fn a_pattern_sykli_refuses_is_refused_with_why() {
        for (text, said) in [
            ("", "empty"),
            ("/AGENTS.md", "leading /"),
            ("docs/", "trailing /"),
            ("a//b", "empty segment"),
            ("./a", "`.` or `..`"),
            ("a/../b", "`.` or `..`"),
            ("..", "`.` or `..`"),
            ("a**", "inside a segment"),
            ("**b", "inside a segment"),
            ("a/***/b", "inside a segment"),
            ("src/?.rs", "`?`"),
            ("src/[ab].rs", "`[`"),
            ("src/a].rs", "`]`"),
            ("src/{a,b}.rs", "`{`"),
            ("src/a}.rs", "`}`"),
            ("a\\b", "`\\`"),
            ("!AGENTS.md", "negation"),
        ] {
            let error = pattern(text)
                .err()
                .unwrap_or_else(|| panic!("{text:?} was read"));
            assert!(error.contains(said), "{text:?}: {error}");
        }
    }
}
