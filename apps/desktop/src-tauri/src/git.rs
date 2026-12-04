mod process;
mod repository;
#[cfg(test)]
mod tests;

use nimblepost_core::CancellationToken;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Error {
    code: &'static str,
    message: &'static str,
}

impl Error {
    pub(crate) fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }

    fn unavailable() -> Self {
        Self::new(
            "executable-unavailable",
            "Git is unavailable. Install Git and make it available on PATH.",
        )
    }

    fn io() -> Self {
        Self::new("process-failed", "Git data could not be read or written.")
    }

    fn unsupported() -> Self {
        Self::new(
            "unsupported",
            "This repository layout or Git configuration is unsupported.",
        )
    }

    fn limit() -> Self {
        Self::new(
            "limit",
            "This repository or diff exceeds the Git panel limits.",
        )
    }

    fn invalid_path() -> Self {
        Self::new(
            "invalid-path",
            "Choose a regular file within this collection.",
        )
    }

    fn stale() -> Self {
        Self::new(
            "stale-state",
            "Git changed since the last review. Refresh and review the selection again.",
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    pub root: PathBuf,
    pub operation_id: u32,
    pub action: Action,
    #[serde(default)]
    pub checkout_draft_files: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Action {
    Status,
    Diff {
        path: String,
        side: Side,
        revision: String,
    },
    Stage {
        path: String,
        revision: String,
        file_revision: String,
        replace_partial: bool,
    },
    StagePaths {
        paths: Vec<String>,
        revision: String,
    },
    Unstage {
        paths: Vec<String>,
        revision: String,
    },
    Commit {
        paths: Vec<String>,
        message: String,
        revision: String,
    },
    SwitchBranch {
        branch: String,
        create: bool,
        revision: String,
    },
    DeleteBranch {
        branch: String,
        oid: String,
        revision: String,
    },
    Fetch {
        remote: String,
        #[serde(default)]
        prune: bool,
        revision: String,
    },
    Pull {
        revision: String,
    },
    Push {
        remote: String,
        destination: String,
        revision: String,
    },
}

impl Action {
    fn uses_remote(&self) -> bool {
        matches!(
            self,
            Self::Fetch { .. } | Self::Pull { .. } | Self::Push { .. }
        )
    }

    fn checks_checkout_drafts(&self) -> bool {
        matches!(
            self,
            Self::Pull { .. } | Self::SwitchBranch { create: false, .. }
        )
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Side {
    Index,
    Worktree,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    repo_root: String,
    has_checkout_drafts: bool,
    branch: Option<String>,
    head_oid: Option<String>,
    revision: String,
    sync_revision: String,
    entries: Vec<Entry>,
    outside_staged_count: usize,
    mutation_block: Option<Error>,
    commit_block: Option<Error>,
    upstream: Option<String>,
    ahead: usize,
    behind: usize,
    sync: Option<SyncState>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncState {
    branches: Vec<LocalBranch>,
    remotes: Vec<String>,
    remote_branches: Option<Vec<RemoteBranchGroup>>,
    upstream: Option<UpstreamBranch>,
    upstream_block: Option<Error>,
    worktree_block: Option<Error>,
    remote_block: Option<Error>,
}

#[derive(Debug, Serialize)]
struct RemoteBranchGroup {
    remote: String,
    branches: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalBranch {
    name: String,
    oid: String,
    upstream_gone: bool,
    checked_out: bool,
    merged: bool,
}

#[derive(Debug, Serialize)]
struct UpstreamBranch {
    remote: String,
    branch: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    path: String,
    index: char,
    worktree: char,
    conflict: bool,
    blocked_reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Reply {
    Status {
        status: Status,
    },
    Diff {
        text: Option<String>,
        binary: bool,
        file_revision: Option<String>,
    },
    Mutation {
        status: Option<Status>,
        effect: Effect,
        oid: Option<String>,
        branch: Option<String>,
        issue: Option<Error>,
        selection_stable: bool,
    },
    Sync {
        status: Option<Status>,
        issue: Option<Error>,
        worktree_changed: bool,
    },
}

impl Reply {
    pub(crate) fn set_checkout_drafts(&mut self, files: &[PathBuf]) {
        let status = match self {
            Self::Status { status } => Some(status),
            Self::Mutation { status, .. } | Self::Sync { status, .. } => status.as_mut(),
            Self::Diff { .. } => None,
        };
        if let Some(status) = status {
            let repo = Path::new(&status.repo_root);
            status.has_checkout_drafts = has_draft_in_repository(repo, files);
        }
    }
}

fn has_draft_in_repository(repo: &Path, files: &[PathBuf]) -> bool {
    files.iter().any(|file| {
        file.starts_with(repo)
            && file
                .parent()
                .and_then(|parent| parent.ancestors().find(|dir| dir.is_dir()))
                .is_some_and(|dir| repository::find(dir).is_ok_and(|root| root == repo))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Effect {
    Applied,
    NotApplied,
    Unknown,
}

pub(crate) async fn execute(
    root: &Path,
    action: Action,
    token: CancellationToken,
    checkout_draft_files: &[PathBuf],
) -> Result<Reply> {
    let executable = process::executable()?;
    if action.checks_checkout_drafts() && !checkout_draft_files.is_empty() {
        let repo = repository::find(root)?;
        if has_draft_in_repository(&repo, checkout_draft_files) {
            return Err(Error::new(
                "checkout-drafts",
                "Save your drafts in this repository before switching branches or pulling.",
            ));
        }
    }
    run(root, action, token, &executable).await
}

async fn run(
    root: &Path,
    action: Action,
    token: CancellationToken,
    executable: &Path,
) -> Result<Reply> {
    let directory = repository::find(root)?;
    let hooks = tempfile::tempdir().map_err(|_| Error::io())?;
    let duration = Duration::from_secs(
        if action.uses_remote() || matches!(action, Action::Commit { .. }) {
            60
        } else {
            10
        },
    );
    let git = process::Git::new(executable, &directory, hooks.path(), token, duration);
    repository::Repo::new(root, &git)?.execute(action).await
}
