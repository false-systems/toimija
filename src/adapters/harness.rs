//! harness.v1 profiles: what a harness is, declared as data instead of a
//! closed table in code. Shape: false-brain `agent-tooling/contracts/harness.v1.md`;
//! rationale and discovery rules: `agent-tooling/harness-contract.md`.
//!
//! Toimija reads the `launch` facet only — how the CLI takes the composed
//! prompt, and the flags a nested (headless) launch adds. The `instructions`,
//! `review` and `trace` facets are other tools' data: a profile carrying them
//! loads here unchanged, and they mean nothing to toimija.
//!
//! Discovery merges by `name`, most specific wins:
//!
//! 1. **Built-in** — the profiles this crate ships as data files
//!    (`src/adapters/harnesses/*.yaml`, compiled in with `include_str!`).
//! 2. **Global** — `$XDG_CONFIG_HOME/toimija/harnesses/*.yaml` (or
//!    `~/.config/toimija/harnesses/`), so a person adds a harness without
//!    waiting for a release.
//! 3. **Repository** — `.toimija/harnesses/*.yaml`, committed and versioned
//!    with the team's repo, then the legacy `agents:` table of
//!    `.toimija/repo.yaml`, which stays the highest-specificity repository
//!    declaration during the transition (today it already overrides the
//!    built-in table).
//!
//! A profile that fails validation fails at load, named — the same
//! fail-fast contract as `agents:` today. A harness no profile names stays
//! `unknown`: its prompt delivery is never guessed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::adapters::agents::PromptStyle;
use crate::config::AgentPromptConfig;
use crate::error::ToimijaError;

/// The schema literal every profile declares.
pub const SCHEMA: &str = "harness.v1";

/// Where a profile came from; the merge order is Builtin < Global <
/// Repository. Any non-builtin declaration disables the built-in codex idle
/// delivery (it can replace the user's own developer_instructions). A
/// repository declaration additionally keeps its declared style against the
/// opencode subcommand reading, as a configured `agents:` entry does today;
/// a global declaration does not, so a global copy of the shipped opencode
/// profile still produces argv `opencode run` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Builtin,
    Global,
    Repository,
}

/// One harness.v1 profile. Facets other than `launch` are ignored here.
#[derive(Debug, Clone, Deserialize)]
pub struct HarnessProfile {
    pub schema: String,
    pub name: String,
    #[allow(dead_code)]
    pub display: Option<String>,
    pub launch: Option<LaunchFacet>,
}

/// The `launch` facet: how the harness takes the composed prompt.
#[derive(Debug, Clone, Deserialize)]
pub struct LaunchFacet {
    /// `positional`, or the literal flag the prompt follows (`--message`).
    pub prompt: String,
    /// Flags a nested (headless) launch adds when the caller passed none.
    pub headless: Option<Vec<String>>,
    /// How an interactive no-task start gets context. Toimija honours
    /// `developer_instructions` for the built-in codex profile only; any
    /// other declaration is reported at load, never silently ignored.
    pub idle: Option<String>,
}

#[derive(Debug, Clone)]
struct SourcedProfile {
    profile: HarnessProfile,
    origin: Origin,
}

/// The merged profiles a command resolves harnesses against.
#[derive(Debug, Clone)]
pub struct Harnesses {
    by_name: BTreeMap<String, SourcedProfile>,
}

/// The built-in profiles, as data files compiled into the crate. The table
/// enumerates which files ship; what each harness is lives in the files.
const BUILTIN: &[(&str, &str)] = &[
    ("claude", include_str!("harnesses/claude.yaml")),
    ("codex", include_str!("harnesses/codex.yaml")),
    ("gemini", include_str!("harnesses/gemini.yaml")),
    ("pi", include_str!("harnesses/pi.yaml")),
    ("opencode", include_str!("harnesses/opencode.yaml")),
    ("vibe", include_str!("harnesses/vibe.yaml")),
];

impl Harnesses {
    /// Load built-in, global and repository profiles and merge them.
    /// `repo_root` is `None` outside a Git repository, where only built-in
    /// and global profiles apply. `agents` is the legacy `agents:` table of
    /// `.toimija/repo.yaml`, applied last at the repository level.
    pub fn load(
        repo_root: Option<&Path>,
        agents: &BTreeMap<String, AgentPromptConfig>,
    ) -> Result<Self, ToimijaError> {
        let global = global_dir();
        let repository = repo_root.map(|root| root.join(".toimija/harnesses"));
        Self::merge(global.as_deref(), repository.as_deref(), agents)
    }

    fn merge(
        global_dir: Option<&Path>,
        repository_dir: Option<&Path>,
        agents: &BTreeMap<String, AgentPromptConfig>,
    ) -> Result<Self, ToimijaError> {
        let mut harnesses = Self {
            by_name: BTreeMap::new(),
        };
        for (name, text) in BUILTIN {
            let profile = parse_profile(text, &builtin_path(name))?;
            harnesses.insert(profile, Origin::Builtin)?;
        }
        if let Some(dir) = global_dir {
            harnesses.read_dir(dir, Origin::Global)?;
        }
        if let Some(dir) = repository_dir {
            harnesses.read_dir(dir, Origin::Repository)?;
        }
        // The legacy `agents:` table stays the highest-specificity
        // repository declaration during the transition: today it already
        // overrides the built-in table, and existing repos keep working
        // unchanged.
        for (name, agent) in agents {
            let profile = HarnessProfile {
                schema: SCHEMA.to_string(),
                name: name.clone(),
                display: None,
                launch: Some(LaunchFacet {
                    prompt: agent.prompt.clone(),
                    headless: None,
                    idle: None,
                }),
            };
            // Validated at config load; a direct-parse failure here is a
            // bug, so fall back to positional rather than aborting a launch.
            harnesses.insert(profile, Origin::Repository)?;
        }
        Ok(harnesses)
    }

    fn read_dir(&mut self, dir: &Path, origin: Origin) -> Result<(), ToimijaError> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(ToimijaError::InvalidHarness {
                    path: dir.to_path_buf(),
                    message: format!("cannot read profile directory: {error}"),
                });
            }
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                matches!(
                    path.extension().and_then(|extension| extension.to_str()),
                    Some("yaml" | "yml")
                )
            })
            .collect();
        files.sort();
        let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
        for file in files {
            let text = fs::read_to_string(&file).map_err(|error| ToimijaError::InvalidHarness {
                path: file.clone(),
                message: format!("cannot read profile: {error}"),
            })?;
            let profile = parse_profile(&text, &file)?;
            if let Some(first) = seen.get(&profile.name) {
                return Err(ToimijaError::InvalidHarness {
                    path: file.clone(),
                    message: format!(
                        "two profiles name `{}` in one directory ({} and {}); merge by name needs one",
                        profile.name,
                        first.display(),
                        file.display()
                    ),
                });
            }
            seen.insert(profile.name.clone(), file.clone());
            self.insert(profile, origin)?;
        }
        Ok(())
    }

    fn insert(&mut self, profile: HarnessProfile, origin: Origin) -> Result<(), ToimijaError> {
        report_unhonoured(&profile, origin);
        report_broken_opencode_argv(&profile, origin);
        self.by_name
            .insert(profile.name.clone(), SourcedProfile { profile, origin });
        Ok(())
    }

    /// The delivery style for a program, matched by basename: the merged
    /// profile's `launch.prompt`. `None` when no profile names the harness
    /// or its profile declares no `launch` facet — unknown, never guessed.
    pub fn prompt_style(&self, program: &str) -> Option<PromptStyle> {
        let sourced = self.by_name.get(basename(program))?;
        let launch = sourced.profile.launch.as_ref()?;
        // Validated at load; a direct-parse failure here is a bug, so fall
        // back to positional rather than aborting a launch over it.
        Some(PromptStyle::from_config(&launch.prompt).unwrap_or(PromptStyle::Positional))
    }

    /// Whether a repository-level declaration names this harness (a
    /// `.toimija/harnesses/` profile or a legacy `agents:` entry). The
    /// opencode subcommand reading keeps a repository declaration's style,
    /// as a configured `agents:` entry does today; a global declaration does
    /// not override it, so a global copy of the shipped profile still
    /// produces argv `opencode run` accepts.
    pub fn declared_at_repository(&self, program: &str) -> bool {
        self.by_name
            .get(basename(program))
            .is_some_and(|sourced| sourced.origin == Origin::Repository)
    }

    /// Whether any non-builtin profile (global or repository) names this
    /// harness. An explicit declaration disables the built-in launch-shape
    /// special cases, as a configured `agents:` entry does today: the
    /// person or team taught toimija this harness, so the built-in
    /// assumptions no longer apply.
    pub fn declared_over_builtin(&self, program: &str) -> bool {
        self.by_name
            .get(basename(program))
            .is_some_and(|sourced| sourced.origin != Origin::Builtin)
    }

    /// The flags a nested (headless) launch adds for this harness, when its
    /// profile declares `launch.headless`.
    pub fn headless_flags(&self, program: &str) -> Option<Vec<String>> {
        self.by_name
            .get(basename(program))?
            .profile
            .launch
            .as_ref()?
            .headless
            .clone()
    }

    /// The built-in profile names, in file order: what `toimija run --help`
    /// names as known agents.
    #[cfg(test)]
    pub fn builtin_names() -> Vec<String> {
        BUILTIN
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect()
    }

    /// Built-in profiles only, no discovery: unit tests stay hermetic.
    #[cfg(test)]
    pub fn builtin() -> Self {
        Self::merge(None, None, &BTreeMap::new()).expect("built-in profiles validate")
    }

    /// Built-in profiles plus repository-level prompt-only declarations,
    /// as the legacy `agents:` table produces them.
    #[cfg(test)]
    pub fn with_repository(entries: &[(&str, &str)]) -> Self {
        let agents: BTreeMap<String, AgentPromptConfig> = entries
            .iter()
            .map(|(name, prompt)| {
                (
                    (*name).to_string(),
                    AgentPromptConfig {
                        prompt: (*prompt).to_string(),
                    },
                )
            })
            .collect();
        Self::merge(None, None, &agents).expect("test profiles validate")
    }

    /// Insert one parsed profile at a given origin (fixture tests).
    #[cfg(test)]
    fn insert_profile(&mut self, profile: HarnessProfile, origin: Origin) {
        self.insert(profile, origin)
            .expect("fixture profile validates");
    }

    /// Built-in profiles plus one parsed profile at a given origin.
    #[cfg(test)]
    pub fn with_profile(text: &str, origin: Origin) -> Self {
        let mut harnesses = Self::builtin();
        let profile = parse_profile(text, Path::new("test profile")).expect("test profile parses");
        harnesses.insert_profile(profile, origin);
        harnesses
    }
}

/// The program's basename: profiles match by the name a CLI resolves by,
/// never by path.
pub(crate) fn basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

fn builtin_path(name: &str) -> PathBuf {
    PathBuf::from(format!("built-in profile {name}"))
}

/// The global profile directory: `$XDG_CONFIG_HOME/toimija/harnesses`, or
/// `~/.config/toimija/harnesses` when XDG_CONFIG_HOME is unset.
fn global_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join("toimija").join("harnesses"));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("toimija")
                .join("harnesses")
        })
}

fn parse_profile(text: &str, path: &Path) -> Result<HarnessProfile, ToimijaError> {
    let profile: HarnessProfile =
        serde_yaml::from_str(text).map_err(|error| ToimijaError::InvalidHarness {
            path: path.to_path_buf(),
            message: format!("does not parse: {error}"),
        })?;
    validate(&profile, path)?;
    Ok(profile)
}

/// A profile that fails validation fails at load, named. Only what toimija
/// reads is validated; facets other tools own are carried through untouched.
fn validate(profile: &HarnessProfile, path: &Path) -> Result<(), ToimijaError> {
    let invalid = |message: String| ToimijaError::InvalidHarness {
        path: path.to_path_buf(),
        message,
    };
    if profile.schema != SCHEMA {
        return Err(invalid(format!(
            "schema must be `{SCHEMA}`, got `{}`",
            profile.schema
        )));
    }
    validate_name(&profile.name).map_err(|why| invalid(why.to_string()))?;
    if let Some(launch) = &profile.launch
        && let Err(message) = PromptStyle::from_config(&launch.prompt)
    {
        return Err(invalid(format!("launch.prompt: {message}")));
    }
    Ok(())
}

pub(crate) fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("name is blank: profiles merge by name");
    }
    // Profiles travel between platforms, including Windows drive-relative paths.
    let drive = matches!(name.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..]);
    if drive || matches!(name, "." | "..") || name.contains(['/', '\\']) {
        return Err("name must be a program basename, not a path");
    }
    Ok(())
}

/// Contract rule: a present facet is honoured or reported, never silently
/// ignored. Toimija honours `launch.idle` only as the built-in codex
/// profile's `developer_instructions` delivery — and any non-builtin
/// declaration of codex disables that built-in path — so every other idle
/// declaration is reported here at load.
fn report_unhonoured(profile: &HarnessProfile, origin: Origin) {
    let Some(launch) = &profile.launch else {
        return;
    };
    let Some(idle) = &launch.idle else {
        return;
    };
    if origin == Origin::Builtin && profile.name == "codex" && idle == "developer_instructions" {
        return;
    }
    tracing::warn!(
        event = "toimija.harness.idle_not_honoured",
        harness = %profile.name,
        idle = %idle,
        "launch.idle is honoured only as the built-in codex profile's \
         developer_instructions delivery; this declaration does not change delivery"
    );
}

/// A repository-declared opencode profile keeps its declared prompt style
/// against the subcommand reading, so `launch.headless` naming `run`
/// together with a flag `prompt` produces `opencode run --prompt …`, which
/// `opencode run` (2.2.5) does not accept — its message is positional,
/// while its one positional argument in the TUI is the folder. Report the
/// combination at load; no single prompt value serves both modes, so the
/// profile author drops the `run` headless flag (nested launches then open
/// the TUI with the declared flag) or keeps the built-in profile, whose
/// subcommand reading serves both.
fn report_broken_opencode_argv(profile: &HarnessProfile, origin: Origin) {
    if origin != Origin::Repository || profile.name != "opencode" {
        return;
    }
    let Some(launch) = &profile.launch else {
        return;
    };
    let flag_prompt = launch.prompt.starts_with('-');
    let run_headless = launch
        .headless
        .as_ref()
        .is_some_and(|flags| flags.iter().any(|flag| flag == "run"));
    if flag_prompt && run_headless {
        tracing::warn!(
            event = "toimija.harness.opencode_run_flag_prompt",
            "a repository opencode profile with a flag launch.prompt and a `run` \
             launch.headless flag produces `opencode run --prompt …`, which opencode run \
             does not accept; no single prompt value serves both the TUI (--prompt) and \
             run (positional message), so drop the run headless flag or keep the \
             built-in profile"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    fn write_profile(dir: &Path, file: &str, text: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(file), text).unwrap();
    }

    const VIBE: &str = "schema: harness.v1\nname: vibe\ndisplay: Mistral Vibe\nlaunch:\n  prompt: positional\n  headless: [-p]\n";

    #[test]
    fn built_in_profiles_match_the_former_table() {
        let harnesses = Harnesses::builtin();
        for name in ["claude", "codex", "gemini", "pi"] {
            assert_eq!(
                harnesses.prompt_style(name),
                Some(PromptStyle::Positional),
                "{name}"
            );
        }
        assert_eq!(
            harnesses.prompt_style("opencode"),
            Some(PromptStyle::Flag("--prompt".into()))
        );
        assert_eq!(
            harnesses.prompt_style("/usr/local/bin/codex"),
            Some(PromptStyle::Positional)
        );
        // Unknown harnesses stay unknown, whatever their name resembles.
        // (vibe is built in now; the_builtin_vibe_profile_delivers_the_packet
        // pins its delivery.)
        assert_eq!(harnesses.prompt_style("pip"), None);
        assert_eq!(harnesses.prompt_style("sh"), None);
    }

    #[test]
    fn global_profiles_extend_and_override_built_ins() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("toimija/harnesses");
        write_profile(&dir, "vibe.yaml", VIBE);
        write_profile(
            &dir,
            "claude.yaml",
            "schema: harness.v1\nname: claude\nlaunch:\n  prompt: --print\n",
        );
        let harnesses = Harnesses::merge(Some(&dir), None, &BTreeMap::new()).unwrap();
        // A new harness is delivered from data alone.
        assert_eq!(
            harnesses.prompt_style("vibe"),
            Some(PromptStyle::Positional)
        );
        assert_eq!(
            harnesses.headless_flags("vibe"),
            Some(vec!["-p".to_string()])
        );
        // A global profile overrides the built-in of the same name.
        assert_eq!(
            harnesses.prompt_style("claude"),
            Some(PromptStyle::Flag("--print".into()))
        );
        // Any non-builtin declaration disables the built-in launch-shape
        // special cases.
        assert!(harnesses.declared_over_builtin("claude"));
    }

    #[test]
    fn repository_profiles_win_over_global_and_built_in() {
        let global = tempfile::tempdir().unwrap();
        let global_dir = global.path().join("toimija/harnesses");
        write_profile(&global_dir, "vibe.yaml", VIBE);
        let repo = tempfile::tempdir().unwrap();
        let repo_dir = repo.path().join(".toimija/harnesses");
        write_profile(
            &repo_dir,
            "vibe.yaml",
            "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: --message\n",
        );
        let harnesses =
            Harnesses::merge(Some(&global_dir), Some(&repo_dir), &BTreeMap::new()).unwrap();
        assert_eq!(
            harnesses.prompt_style("vibe"),
            Some(PromptStyle::Flag("--message".into()))
        );
        assert!(harnesses.declared_over_builtin("vibe"));
    }

    #[test]
    fn legacy_agents_table_stays_the_highest_repository_declaration() {
        let repo = tempfile::tempdir().unwrap();
        let repo_dir = repo.path().join(".toimija/harnesses");
        write_profile(
            &repo_dir,
            "vibe.yaml",
            "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: --message\n",
        );
        let agents = BTreeMap::from([(
            "vibe".to_string(),
            AgentPromptConfig {
                prompt: "positional".to_string(),
            },
        )]);
        let harnesses = Harnesses::merge(None, Some(&repo_dir), &agents).unwrap();
        assert_eq!(
            harnesses.prompt_style("vibe"),
            Some(PromptStyle::Positional)
        );
        assert!(harnesses.declared_over_builtin("vibe"));
    }

    #[test]
    fn profile_names_are_program_basenames() {
        for name in [
            "bin/vibe",
            "/bin/vibe",
            "vibe/",
            ".",
            "..",
            r"bin\vibe",
            "C:vibe",
        ] {
            let text = format!("schema: harness.v1\nname: '{name}'\n");
            let error = parse_profile(&text, Path::new("agent.yaml")).unwrap_err();
            assert!(error.to_string().contains("name"), "{error}");
        }
    }

    #[test]
    fn a_profile_that_fails_validation_fails_at_load() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("toimija/harnesses");
        for (file, text, expected) in [
            (
                "bad-schema.yaml",
                "schema: harness.v2\nname: vibe\n",
                "schema",
            ),
            ("blank-name.yaml", "schema: harness.v1\nname: ''\n", "name"),
            (
                "bad-prompt.yaml",
                "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: message\n",
                "launch.prompt",
            ),
            ("unparseable.yaml", "schema: [", "does not parse"),
        ] {
            write_profile(&dir, file, text);
            let error = Harnesses::merge(Some(&dir), None, &BTreeMap::new()).unwrap_err();
            let rendered = error.to_string();
            assert!(
                rendered.contains(expected) && rendered.contains(file),
                "{file}: {rendered}"
            );
            fs::remove_file(dir.join(file)).unwrap();
        }
    }

    #[test]
    fn two_profiles_naming_the_same_harness_at_one_level_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("toimija/harnesses");
        write_profile(&dir, "a.yaml", VIBE);
        write_profile(&dir, "b.yaml", VIBE);
        let error = Harnesses::merge(Some(&dir), None, &BTreeMap::new()).unwrap_err();
        assert!(error.to_string().contains("vibe"), "{error}");
    }

    #[test]
    fn a_profile_without_a_launch_facet_is_unknown_to_toimija() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("toimija/harnesses");
        write_profile(
            &dir,
            "reader.yaml",
            "schema: harness.v1\nname: reader\ninstructions:\n  reads: AGENTS.md\n",
        );
        let harnesses = Harnesses::merge(Some(&dir), None, &BTreeMap::new()).unwrap();
        assert_eq!(harnesses.prompt_style("reader"), None);
    }

    /// The golden fixture of the contract, vendored from false-brain
    /// `agent-tooling/contracts/harness.v1.fixture.json` at commit
    /// 16744971be9c25c8d6b913e6b501d42ebbefaa8d. The digest below pins the
    /// vendored copy: if the file changes, this test fails until the pin is
    /// re-checked against the upstream contract.
    #[test]
    fn the_golden_fixture_loads_and_delivers() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("harness.v1.fixture.json");
        let text = fs::read_to_string(&path).unwrap();
        let digest = format!("{:x}", sha2::Sha256::digest(text.as_bytes()));
        assert_eq!(
            digest, "5acdd9cf591257f36de1e5c427cee4ee73a8bb2b7510fd5690691976986541f8",
            "fixture drifted from its pin"
        );

        let profile = parse_profile(&text, &path).unwrap();
        assert_eq!(profile.name, "vibe");
        let launch = profile.launch.as_ref().unwrap();
        assert_eq!(launch.prompt, "positional");
        assert_eq!(launch.headless, Some(vec!["-p".to_string()]));

        // The live bug this contract fixes: `toimija run vibe` delivered
        // `undelivered: ["packet"]` because vibe was in no table. As a
        // repository profile, the same fixture delivers the packet.
        let mut harnesses = Harnesses::builtin();
        harnesses.insert_profile(profile, Origin::Repository);
        assert_eq!(
            harnesses.prompt_style("vibe"),
            Some(PromptStyle::Positional)
        );
        assert_eq!(
            harnesses.headless_flags("vibe"),
            Some(vec!["-p".to_string()])
        );
        assert!(harnesses.declared_over_builtin("vibe"));
    }

    /// The built-in vibe profile ships the launch facet the fixture pins:
    /// `toimija run vibe` delivers the packet as a positional argument, by
    /// basename like every known agent, and a nested launch is headless
    /// (`vibe -p`), opening no tab.
    #[test]
    fn the_builtin_vibe_profile_delivers_the_packet() {
        let harnesses = Harnesses::builtin();
        assert_eq!(
            harnesses.prompt_style("vibe"),
            Some(PromptStyle::Positional)
        );
        assert_eq!(
            harnesses.prompt_style("/usr/local/bin/vibe"),
            Some(PromptStyle::Positional)
        );
        assert_eq!(
            harnesses.headless_flags("vibe"),
            Some(vec!["-p".to_string()])
        );
        assert!(!harnesses.declared_over_builtin("vibe"));
    }
}
