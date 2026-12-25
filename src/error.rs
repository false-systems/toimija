use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ToimijaError {
    #[error("not a Git repository: run `git init` or move into a repo")]
    NotGitRepo,
    #[error("no .toimija/repo.yaml")]
    MissingConfig,
    // `reason` is deliberately not named `source`: a field named `source` is
    // also the error's chain link, and anyhow's `{:#}` printing would then
    // show the reason twice (once embedded here, once as the chain link).
    // Embedded once here, it reaches both anyhow's chain printing and plain
    // `to_string()` consumers (the workspace packet's gap notes) whole.
    #[error("invalid repo config at {path}: {reason}")]
    InvalidConfig {
        path: PathBuf,
        reason: serde_yaml::Error,
    },
    #[error("invalid agents config at {path}: {message}")]
    InvalidAgents { path: PathBuf, message: String },
    #[error("invalid harness profile at {path}: {message}")]
    InvalidHarness { path: PathBuf, message: String },
    #[error("invalid validation config at {path}: {message}")]
    InvalidValidation { path: PathBuf, message: String },
    /// `reason` is not named `source` on purpose: see `InvalidConfig`. The
    /// refusal names the file and why it was not read exactly once.
    #[error("failed to read config at {path}: {reason}")]
    ReadConfig {
        path: PathBuf,
        reason: std::io::Error,
    },
    #[error("git command failed: {command} exited {status}")]
    GitCommand { command: String, status: i32 },
    #[error("required command not found: {0}")]
    CommandNotFound(String),
}
