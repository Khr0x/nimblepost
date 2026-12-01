use super::{
    Action, Error, Git, Reply, Repo, Result, Snapshot, Status, is_link, metadata, oid, utf8,
};
use crate::git::{LocalBranch, RemoteBranchGroup, SyncState, UpstreamBranch, process::Transport};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tauri::Url;

struct Config<'a> {
    settings: Vec<(&'a str, &'a str)>,
}

struct Upstream<'a> {
    remote: &'a str,
    branch: &'a str,
}

impl<'a> Config<'a> {
    fn parse(raw: &'a [u8]) -> Result<Self> {
        let settings = utf8(raw)?
            .split_terminator('\0')
            .map(|line| line.split_once('\n').unwrap_or((line, "")))
            .collect();
        Ok(Self { settings })
    }

    fn get(&self, name: &str) -> Result<Option<&'a str>> {
        let mut values = self.settings.iter().filter(|(key, _)| *key == name);
        let value = values.next().map(|(_, value)| *value);
        if values.next().is_some() {
            return Err(remote_config_error());
        }
        Ok(value)
    }

    fn remotes(&self) -> Vec<String> {
        self.settings
            .iter()
            .filter_map(|(key, _)| {
                let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
                remote_name(name).then_some(name)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn upstream(&self, branch: Option<&str>) -> Result<Option<Upstream<'a>>> {
        let Some(branch) = branch else {
            return Ok(None);
        };
        match (
            self.get(&format!("branch.{branch}.remote"))?,
            self.get(&format!("branch.{branch}.merge"))?,
        ) {
            (Some(remote), Some(reference)) if remote_name(remote) => {
                let branch = reference
                    .strip_prefix("refs/heads/")
                    .filter(|branch| !branch.is_empty())
                    .ok_or_else(remote_config_error)?;
                Ok(Some(Upstream { remote, branch }))
            }
            (None, None) => Ok(None),
            _ => Err(remote_config_error()),
        }
    }

    fn validate_network(&self, remote: &str, push: bool) -> Result<&'a str> {
        if !remote_name(remote)
            || self
                .settings
                .iter()
                .any(|(key, _)| !safe_local_setting(key))
        {
            return Err(remote_config_error());
        }
        let url = self
            .get(&format!("remote.{remote}.url"))?
            .ok_or_else(|| Error::new("unknown-remote", "Choose a configured Git remote."))?;
        let expected = format!("+refs/heads/*:refs/remotes/{remote}/*");
        if self.get(&format!("remote.{remote}.fetch"))? != Some(expected.as_str()) {
            return Err(remote_config_error());
        }
        if push && let Some(push_url) = self.get(&format!("remote.{remote}.pushurl"))? {
            return Ok(push_url);
        }
        Ok(url)
    }
}

impl Repo<'_> {
    async fn local_config(&self) -> Result<Vec<u8>> {
        self.git
            .read(&["config", "--local", "--no-includes", "--null", "--list"])
            .await
    }

    pub(super) async fn sync_status(&self, mut status: Status) -> Status {
        let catalog = self.sync_catalog(&status).await;
        status.sync = Some(catalog.unwrap_or_else(|issue| SyncState {
            branches: Vec::new(),
            remotes: Vec::new(),
            remote_branches: None,
            upstream: None,
            upstream_block: None,
            worktree_block: Some(Error::new("branch-list", "Git branches could not be read.")),
            remote_block: Some(issue),
        }));
        status
    }

    async fn sync_catalog(&self, status: &Status) -> Result<SyncState> {
        let branches = self.local_branches(status).await?;
        let raw = self.local_config().await?;
        let config = Config::parse(&raw)?;
        let remotes = config.remotes();
        let (upstream, upstream_block) = match config.upstream(status.branch.as_deref()) {
            Ok(upstream) => (
                upstream.map(|value| UpstreamBranch {
                    remote: value.remote.to_owned(),
                    branch: value.branch.to_owned(),
                }),
                None,
            ),
            Err(issue) => (None, Some(issue)),
        };
        let worktree_block = self.ensure_root().err();
        let remote_block = self
            .ensure_root()
            .and_then(|()| {
                if config
                    .settings
                    .iter()
                    .all(|(key, _)| safe_local_setting(key))
                {
                    Ok(())
                } else {
                    Err(remote_config_error())
                }
            })
            .err()
            .or_else(|| {
                remotes.is_empty().then(|| {
                    Error::new(
                        "no-remotes",
                        "Configure a Git remote to sync this repository.",
                    )
                })
            });
        Ok(SyncState {
            branches,
            remote_branches: self.remote_branches(&remotes).await.ok(),
            remotes,
            upstream,
            upstream_block,
            worktree_block,
            remote_block,
        })
    }

    async fn remote_branches(&self, remotes: &[String]) -> Result<Vec<RemoteBranchGroup>> {
        if remotes.is_empty() || !self.prefix.is_empty() {
            return Ok(Vec::new());
        }
        let prefixes: Vec<_> = remotes
            .iter()
            .map(|remote| format!("refs/remotes/{remote}/"))
            .collect();
        let limit = format!("--count={}", super::MAX_ENTRIES + 1);
        let mut args = vec![
            "for-each-ref",
            &limit,
            "--format=%(refname:strip=2)%00%(symref)",
        ];
        args.extend(prefixes.iter().map(String::as_str));
        let output = self.git.read(&args).await?;
        let mut groups = BTreeMap::<&str, Vec<String>>::new();
        for (index, line) in utf8(&output)?.lines().enumerate() {
            if index == super::MAX_ENTRIES {
                return Err(Error::limit());
            }
            let (name, symbolic) = line.split_once('\0').ok_or_else(Error::io)?;
            if symbolic.is_empty() {
                let (remote, branch) = name.split_once('/').ok_or_else(Error::io)?;
                groups.entry(remote).or_default().push(branch.to_owned());
            }
        }
        Ok(groups
            .into_iter()
            .map(|(remote, branches)| RemoteBranchGroup {
                remote: remote.to_owned(),
                branches,
            })
            .collect())
    }

    async fn local_branches(&self, status: &Status) -> Result<Vec<LocalBranch>> {
        let output = self.git.read(&[
            "for-each-ref",
            "--format=%(refname:strip=2)%00%(objectname)%00%(upstream:track,nobracket)%00%(if)%(worktreepath)%(then)yes%(end)",
            "refs/heads/",
        ]).await?;
        let merged = if let Some(head) = &status.head_oid
            && status.branch.is_some()
        {
            self.git
                .read(&[
                    "for-each-ref",
                    "--merged",
                    head,
                    "--format=%(objectname)",
                    "refs/heads/",
                ])
                .await?
        } else {
            Vec::new()
        };
        let merged: BTreeSet<_> = utf8(&merged)?.lines().collect();
        let mut branches = Vec::new();
        for line in utf8(&output)?.lines() {
            let mut fields = line.split('\0');
            let (Some(name), Some(tip), Some(tracking), Some(checked_out), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(Error::io());
            };
            if branches.len() == super::MAX_ENTRIES {
                return Err(Error::limit());
            }
            branches.push(LocalBranch {
                name: name.to_owned(),
                oid: oid(tip.as_bytes())?.to_owned(),
                upstream_gone: tracking == "gone",
                checked_out: checked_out == "yes" || status.branch.as_deref() == Some(name),
                merged: merged.contains(tip),
            });
        }
        Ok(branches)
    }

    fn ensure_root(&self) -> Result<()> {
        if self.prefix.is_empty() {
            return Ok(());
        }
        Err(Error::new(
            "repository-root",
            "Open the collection at the repository root to change branches or sync.",
        ))
    }

    fn ensure_checkout(&self, status: &Status) -> Result<()> {
        self.ensure_root()?;
        status.ensure_mutable()?;
        if status.entries.is_empty() {
            return Ok(());
        }
        Err(Error::new(
            "dirty-worktree",
            "Commit or move your local changes before pulling.",
        ))
    }

    async fn check_checkout_index(&self) -> Result<()> {
        let raw = self.git.read(&["ls-files", "-v", "--stage", "-z"]).await?;
        if raw.split(|byte| *byte == 0).any(|record| {
            matches!(record.first(), Some(b'S' | b'a'..=b'z'))
                || record.get(2..9) == Some(b"160000 ")
        }) {
            return Err(Error::new(
                "checkout-index",
                "Use Git to switch or pull in repositories with hidden index entries or submodules.",
            ));
        }
        Ok(())
    }

    pub(super) async fn sync(&self, before: Snapshot, action: Action) -> Result<Reply> {
        self.ensure_root()?;
        let revision = match &action {
            Action::SwitchBranch { revision, .. }
            | Action::DeleteBranch { revision, .. }
            | Action::Fetch { revision, .. }
            | Action::Pull { revision }
            | Action::Push { revision, .. } => revision,
            _ => unreachable!("only synchronization actions reach this handler"),
        };
        before.status.check_sync(revision)?;
        if matches!(action, Action::Pull { .. }) {
            self.ensure_checkout(&before.status)?;
        } else if matches!(action, Action::SwitchBranch { .. }) {
            before.status.ensure_mutable()?;
        }
        if matches!(action, Action::SwitchBranch { .. } | Action::Pull { .. }) {
            self.check_checkout_index().await?;
        }
        let mut checkout_started = false;
        let push = matches!(action, Action::Push { .. });
        let result = match action {
            Action::SwitchBranch { branch, create, .. } => {
                self.switch(&before.status, &branch, create, &mut checkout_started)
                    .await
            }
            Action::DeleteBranch { branch, oid, .. } => {
                self.delete_branch(&before.status, &branch, &oid).await
            }
            Action::Fetch { remote, prune, .. } => self.fetch_configured(&remote, prune).await,
            Action::Pull { .. } => self.pull(&before, &mut checkout_started).await,
            Action::Push {
                remote,
                destination,
                ..
            } => self.push(&before.status, &remote, &destination).await,
            _ => unreachable!(),
        };
        let after = self.git.reconcile();
        let repo = Repo {
            git: &after,
            prefix: self.prefix.clone(),
        };
        let status = match repo.snapshot().await {
            Ok(snapshot) => Some(repo.sync_status(snapshot.status).await),
            Err(_) => None,
        };
        let worktree_changed = checkout_started
            && status.as_ref().is_none_or(|status| {
                status.branch != before.status.branch
                    || status.head_oid != before.status.head_oid
                    || status.entries != before.status.entries
            });
        let issue = result.err().map(|error| {
            if push && matches!(error.code, "cancelled" | "timeout" | "limit") {
                Error::new(
                    error.code,
                    "Push was interrupted. Fetch to check whether the remote received the commit.",
                )
            } else {
                error
            }
        }).or_else(|| status.is_none().then(|| {
            Error::new("status-unknown", "Refresh Git status to verify the outcome.")
        }));
        Ok(Reply::Sync {
            status,
            issue,
            worktree_changed,
        })
    }

    async fn switch(
        &self,
        status: &Status,
        branch: &str,
        create: bool,
        started: &mut bool,
    ) -> Result<()> {
        let reference = format!("refs/heads/{branch}");
        if branch == "HEAD" || branch.starts_with('-') || !valid_ref(self.git, &reference).await? {
            return Err(Error::new(
                "invalid-branch",
                "Enter a valid Git branch name.",
            ));
        }
        let exists = self
            .git
            .run(&["show-ref", "--verify", "--quiet", &reference], None, None)
            .await?;
        if !create && !exists.success() {
            return Err(Error::new(
                "unknown-branch",
                "Choose an existing local branch.",
            ));
        }
        if create && exists.success() {
            return Err(Error::new(
                "branch-exists",
                "A branch with that name already exists.",
            ));
        }
        let mut args = vec![
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
        ];
        if create {
            args.extend(["--no-track", "--create", branch]);
        } else {
            args.extend(["--", branch]);
        }
        let fresh = self.snapshot().await?;
        fresh.status.ensure_mutable()?;
        fresh.status.check_sync(&status.sync_revision)?;
        *started = true;
        self.git.run(&args, None, None).await?.checked_checkout()?;
        Ok(())
    }

    async fn delete_branch(&self, status: &Status, branch: &str, expected_oid: &str) -> Result<()> {
        status.ensure_mutable()?;
        let reference = format!("refs/heads/{branch}");
        if branch.starts_with('-') || !valid_ref(self.git, &reference).await? {
            return Err(Error::new(
                "invalid-branch",
                "Choose an existing local branch.",
            ));
        }
        let candidate = self
            .local_branches(status)
            .await?
            .into_iter()
            .find(|candidate| candidate.name == branch && candidate.oid == expected_oid)
            .ok_or_else(Error::stale)?;
        if candidate.checked_out {
            return Err(Error::new(
                "branch-in-use",
                "Switch away from this branch before deleting it.",
            ));
        }
        if !candidate.merged {
            return Err(Error::new(
                "branch-not-merged",
                "Git could not verify that this branch is merged into the active branch.",
            ));
        }
        self.snapshot()
            .await?
            .status
            .check_sync(&status.sync_revision)?;
        let live = self
            .git
            .run(&["show-ref", "--verify", "--hash", &reference], None, None)
            .await?;
        if !live.success() || live.bytes.trim_ascii() != expected_oid.as_bytes() {
            return Err(Error::stale());
        }
        // Git rechecks checked-out branches and merge safety, and removes the tracking config.
        self.git.read(&["branch", "--delete", "--", branch]).await?;
        Ok(())
    }

    async fn fetch_configured(&self, remote: &str, prune: bool) -> Result<()> {
        let raw = self.local_config().await?;
        let config = Config::parse(&raw)?;
        self.fetch(&config, remote, None, prune).await
    }

    async fn fetch(
        &self,
        config: &Config<'_>,
        remote: &str,
        branch: Option<&str>,
        prune: bool,
    ) -> Result<()> {
        let endpoint = config.validate_network(remote, false)?;
        let refspec = if let Some(reference) = branch {
            let branch = reference
                .strip_prefix("refs/heads/")
                .ok_or_else(remote_config_error)?;
            format!("+{reference}:refs/remotes/{remote}/{branch}")
        } else {
            format!("+refs/heads/*:refs/remotes/{remote}/*")
        };
        let transport = operation_transport(self.git, endpoint).await?;
        self.git
            .remote(
                &[
                    "fetch",
                    "--atomic",
                    "--no-tags",
                    if prune { "--prune" } else { "--no-prune" },
                    "--no-prune-tags",
                    "--no-auto-maintenance",
                    "--no-recurse-submodules",
                    "--no-write-fetch-head",
                    "--refmap=",
                    "--",
                    remote,
                    &refspec,
                ],
                transport,
            )
            .await?
            .checked_remote(false)?;
        Ok(())
    }

    async fn pull(&self, before: &Snapshot, started: &mut bool) -> Result<()> {
        let raw = self.local_config().await?;
        let config = Config::parse(&raw)?;
        let upstream = config
            .upstream(before.status.branch.as_deref())?
            .ok_or_else(|| {
                Error::new("missing-upstream", "Set an upstream branch before pulling.")
            })?;
        let upstream_ref = format!("refs/heads/{}", upstream.branch);
        if !valid_ref(self.git, &upstream_ref).await? {
            return Err(remote_config_error());
        }
        self.fetch(&config, upstream.remote, Some(&upstream_ref), false)
            .await?;
        let tracked = format!(
            "refs/remotes/{}/{}^{{commit}}",
            upstream.remote, upstream.branch,
        );
        let target = self.git.read(&["rev-parse", "--verify", &tracked]).await?;
        let target = oid(target.trim_ascii())?;
        let fresh = self.snapshot().await?;
        self.ensure_checkout(&fresh.status)?;
        if fresh.status.branch != before.status.branch
            || fresh.status.head_oid != before.status.head_oid
            || fresh.index != before.index
            || self.local_config().await? != raw
        {
            return Err(Error::stale());
        }
        self.check_checkout_index().await?;
        *started = true;
        self.git
            .run(
                &[
                    "merge",
                    "--ff-only",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                    "--no-edit",
                    "--no-squash",
                    "--commit",
                    "--no-verify-signatures",
                    "--no-gpg-sign",
                    "--",
                    target,
                ],
                None,
                None,
            )
            .await?
            .checked_checkout()?;
        Ok(())
    }

    async fn push(
        &self,
        status: &Status,
        selected_remote: &str,
        confirmed_branch: &str,
    ) -> Result<()> {
        status.ensure_mutable()?;
        let branch = status.branch.as_deref().ok_or_else(no_push_branch)?;
        let head = status.head_oid.as_deref().ok_or_else(no_push_branch)?;
        let raw = self.local_config().await?;
        let config = Config::parse(&raw)?;
        let upstream = config.upstream(Some(branch))?;
        let local = format!("refs/heads/{branch}");
        let destination_branch = match &upstream {
            Some(upstream) if upstream.remote == selected_remote => upstream.branch,
            Some(_) => return Err(Error::stale()),
            None => branch,
        };
        if destination_branch != confirmed_branch {
            return Err(Error::stale());
        }
        let destination = format!("refs/heads/{destination_branch}");
        if !valid_ref(self.git, &destination).await? {
            return Err(remote_config_error());
        }
        let endpoint = config.validate_network(selected_remote, true)?;
        let transport = operation_transport(self.git, endpoint).await?;
        let source = if upstream.is_none() { &local } else { head };
        let refspec = format!("{source}:{destination}");
        let mut args = vec![
            "push",
            "--porcelain",
            "--no-force",
            "--no-follow-tags",
            "--no-signed",
            "--recurse-submodules=no",
        ];
        if upstream.is_none() {
            args.push("--set-upstream");
        }
        args.extend(["--", selected_remote, &refspec]);
        self.snapshot()
            .await?
            .status
            .check_sync(&status.sync_revision)?;
        if raw != self.local_config().await? {
            return Err(Error::stale());
        }
        self.git
            .remote(&args, transport)
            .await?
            .checked_remote(true)?;
        Ok(())
    }
}

impl Status {
    fn check_sync(&self, revision: &str) -> Result<()> {
        if self.sync_revision == revision {
            Ok(())
        } else {
            Err(Error::stale())
        }
    }
}

async fn valid_ref(git: &Git<'_>, reference: &str) -> Result<bool> {
    let result = git
        .run(&["check-ref-format", reference], None, None)
        .await?;
    Ok(result.success())
}

fn no_push_branch() -> Error {
    Error::new(
        "no-push-branch",
        "Check out a branch with at least one commit before pushing.",
    )
}

fn remote_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !value.contains("..")
        && !value.ends_with('.')
}

fn safe_local_setting(key: &str) -> bool {
    if matches!(
        key,
        "core.repositoryformatversion"
            | "core.filemode"
            | "core.bare"
            | "core.logallrefupdates"
            | "core.ignorecase"
            | "core.precomposeunicode"
            | "core.symlinks"
            | "core.autocrlf"
            | "core.safecrlf"
            | "core.eol"
            | "core.longpaths"
            | "core.sharedrepository"
            | "core.hookspath"
            | "user.name"
            | "user.email"
            | "commit.gpgsign"
            | "init.defaultbranch"
            | "extensions.objectformat"
            | "extensions.refstorage"
            | "remote.pushdefault"
            | "push.default"
            | "pull.ff"
            | "pull.rebase"
            | "merge.ff"
            | "merge.autostash"
    ) {
        return true;
    }
    if let Some((section, setting)) = key.rsplit_once('.') {
        return (section.starts_with("branch.")
            && matches!(
                setting,
                "remote" | "merge" | "rebase" | "pushremote" | "vscode-merge-base"
            ))
            || (section.starts_with("remote.")
                && matches!(
                    setting,
                    "url" | "pushurl" | "fetch" | "tagopt" | "prune" | "prunetags" | "gh-resolved"
                ));
    }
    false
}

fn remote_config_error() -> Error {
    Error::new(
        "remote-config",
        "This remote uses a Git configuration that Git Changes cannot run safely.",
    )
}

async fn operation_transport(git: &Git<'_>, endpoint: &str) -> Result<Transport> {
    let protocol = if Path::new(endpoint).is_absolute() {
        check_local_remote(git, Path::new(endpoint)).await?;
        "file"
    } else if let Ok(url) = Url::parse(endpoint)
        && endpoint.contains("://")
    {
        if url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err(remote_config_error());
        }
        match url.scheme() {
            "https" if url.username().is_empty() && url.host().is_some() => {
                return https_transport(git).await;
            }
            "ssh"
                if url.host_str().is_some_and(|host| !host.starts_with('-'))
                    && safe_ssh_user(url.username())
                    && url.path().starts_with('/') =>
            {
                "ssh"
            }
            "file" if url.host_str().is_none_or(|host| host == "localhost") => {
                let path = url.to_file_path().map_err(|_| remote_config_error())?;
                check_local_remote(git, &path).await?;
                "file"
            }
            _ => return Err(remote_config_error()),
        }
    } else if let Some((address, path)) = endpoint.split_once(':')
        && let Some((user, host)) = address.split_once('@')
        && !user.is_empty()
        && safe_ssh_user(user)
        && !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && !path.is_empty()
        && !path.starts_with('-')
        && !path.contains(|ch: char| ch.is_control())
    {
        "ssh"
    } else {
        return Err(remote_config_error());
    };
    Ok(Transport {
        protocol,
        helpers: Vec::new(),
        ca_file: None,
    })
}

fn safe_ssh_user(user: &str) -> bool {
    !user.starts_with('-')
        && user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

async fn https_transport(git: &Git<'_>) -> Result<Transport> {
    let raw = git
        .read(&[
            "config",
            "--null",
            "--show-scope",
            "--show-origin",
            "--list",
            "--includes",
        ])
        .await?;
    https_settings(&raw)
}

fn https_settings(raw: &[u8]) -> Result<Transport> {
    let mut records = utf8(raw)?.split_terminator('\0');
    let mut helpers = Vec::new();
    let mut ca_file = None;
    while let Some(scope) = records.next() {
        let origin = records.next().ok_or_else(Error::io)?;
        let record = records.next().ok_or_else(Error::io)?;
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        // Apple Git reports its bundled credential helper with unknown scope.
        let apple_keychain = cfg!(target_os = "macos")
            && scope == "unknown"
            && record == "credential.helper\nosxkeychain"
            && (origin == "file:/Library/Developer/CommandLineTools/usr/share/git-core/gitconfig"
                || origin.starts_with("file:/")
                    && origin.ends_with(".app/Contents/Developer/usr/share/git-core/gitconfig"));
        if !matches!(scope, "system" | "global") && !apple_keychain {
            continue;
        }
        if key == "http.sslcainfo" {
            ca_file = Path::new(value).is_absolute().then(|| PathBuf::from(value));
        }
        if key != "credential.helper" {
            continue;
        }
        if value.is_empty() {
            helpers.clear();
        }
        if let Some(helper) = [
            "osxkeychain",
            "manager",
            "manager-core",
            "libsecret",
            "wincred",
        ]
        .into_iter()
        .find(|helper| *helper == value)
            && !helpers.contains(&helper)
        {
            helpers.push(helper);
        }
    }
    Ok(Transport {
        protocol: "https",
        helpers,
        ca_file,
    })
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn apple_git_keychain_is_accepted_only_from_the_bundled_config() {
    for origin in [
        "file:/Applications/Xcode.app/Contents/Developer/usr/share/git-core/gitconfig",
        "file:/Library/Developer/CommandLineTools/usr/share/git-core/gitconfig",
    ] {
        let config = format!("unknown\0{origin}\0credential.helper\nosxkeychain\0");
        assert_eq!(
            https_settings(config.as_bytes()).unwrap().helpers,
            ["osxkeychain"]
        );
    }
    let config = b"unknown\0file:/tmp/gitconfig\0credential.helper\nosxkeychain\0\
        local\0file:.git/config\0credential.helper\nosxkeychain\0\
        unknown\0file:/Applications/Xcode.app/Contents/Developer/usr/share/git-core/gitconfig\0http.sslcainfo\n/tmp/ca.pem\0";
    let settings = https_settings(config).unwrap();
    assert!(settings.helpers.is_empty());
    assert!(settings.ca_file.is_none());
}

async fn check_local_remote(git: &Git<'_>, path: &Path) -> Result<()> {
    if path == git.directory
        || metadata(path)?.is_none_or(|item| !item.is_dir() || is_link(&item))
        || metadata(&path.join("config"))?.is_none_or(|item| !item.is_file() || is_link(&item))
    {
        return Err(Error::new(
            "git-remote",
            "The local Git remote must be an available bare repository.",
        ));
    }
    let location = path.join("config");
    let raw = git
        .read(&[
            "config",
            "--file",
            location.to_str().ok_or_else(remote_config_error)?,
            "--no-includes",
            "--null",
            "--list",
        ])
        .await?;
    let config = Config::parse(&raw)?;
    if config.get("core.bare")? != Some("true")
        || config
            .settings
            .iter()
            .any(|(key, _)| !safe_local_setting(key))
    {
        return Err(remote_config_error());
    }
    Ok(())
}
