use super::*;
use std::{fs, process::Command};
use tempfile::TempDir;

struct Fixture {
    _temporary: TempDir,
    root: PathBuf,
    collection: PathBuf,
    executable: PathBuf,
}

#[tokio::test]
async fn checkout_drafts_use_the_nearest_repository() {
    let fixture = Fixture::new();
    fixture.write("request.yml", b"main");
    fs::write(
        fixture.root.join(".gitignore"),
        b"collection/independent/\n",
    )
    .unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-qm", "Initial"]);
    fixture.git(&["branch", "next"]);
    fixture.git(&["init", "-q", "-b", "main", "collection/independent"]);
    let independent = fixture.collection.join("independent");
    let nested_file = independent.join("request.yml");
    let drafts = [fixture.collection.join("request.yml"), nested_file.clone()];
    let mut reply = fixture.root_call(Action::Status).await.unwrap();
    reply.set_checkout_drafts(std::slice::from_ref(&nested_file));
    assert!(matches!(&reply, Reply::Status { status } if !status.has_checkout_drafts));
    reply.set_checkout_drafts(&drafts);
    let Reply::Status { status } = reply else {
        panic!("expected status");
    };
    assert!(status.has_checkout_drafts);

    let mut child = execute(&independent, Action::Status, CancellationToken::new(), &[])
        .await
        .unwrap();
    child.set_checkout_drafts(&drafts);
    assert!(matches!(child, Reply::Status { status } if status.has_checkout_drafts));
    let error = execute(
        &independent,
        Action::Pull {
            revision: String::new(),
        },
        CancellationToken::new(),
        std::slice::from_ref(&nested_file),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "checkout-drafts");

    let switch = || Action::SwitchBranch {
        branch: "next".into(),
        create: false,
        revision: status.sync_revision.clone(),
    };
    for action in [
        switch(),
        Action::Pull {
            revision: status.sync_revision.clone(),
        },
    ] {
        let error = execute(&fixture.root, action, CancellationToken::new(), &drafts)
            .await
            .unwrap_err();
        assert_eq!(error.code, "checkout-drafts");
    }
    let reply = execute(
        &fixture.root,
        switch(),
        CancellationToken::new(),
        &[nested_file],
    )
    .await
    .unwrap();
    assert!(matches!(reply, Reply::Sync { issue: None, .. }));
    assert_eq!(
        fixture.git(&["branch", "--show-current"]).trim_ascii(),
        b"next"
    );
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let collection = root.join("collection");
        fs::create_dir(&collection).unwrap();
        let this = Self {
            _temporary: temporary,
            root,
            collection,
            executable: process::executable().unwrap(),
        };
        this.git(&["init", "-q", "-b", "main"]);
        this.git(&["config", "user.name", "Git fixture"]);
        this.git(&["config", "user.email", "fixture@example.invalid"]);
        this.git(&["config", "commit.gpgsign", "false"]);
        // Tests compare file bytes after checkout and pull.
        this.git(&["config", "core.autocrlf", "false"]);
        this
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let output = Command::new(&self.executable)
            .current_dir(&self.root)
            .args([
                "-c",
                "core.hooksPath=.git/fixture-no-hooks",
                "-c",
                "core.fsmonitor=false",
                "--literal-pathspecs",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture Git: {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.collection.join(name), bytes).unwrap();
    }

    fn index(&self) -> Vec<u8> {
        fs::read(self.root.join(".git/index")).unwrap()
    }

    async fn call(&self, action: Action) -> Result<Reply> {
        run(
            &self.collection,
            action,
            CancellationToken::new(),
            &self.executable,
        )
        .await
    }

    async fn root_call(&self, action: Action) -> Result<Reply> {
        run(
            &self.root,
            action,
            CancellationToken::new(),
            &self.executable,
        )
        .await
    }

    async fn status(&self) -> Status {
        let Reply::Status { status } = self.call(Action::Status).await.unwrap() else {
            panic!("expected status")
        };
        status
    }

    async fn diff(&self, status: &Status, path: &str, side: Side) -> Result<Reply> {
        self.call(Action::Diff {
            path: path.into(),
            side,
            revision: status.revision.clone(),
        })
        .await
    }

    async fn prepare(&self, path: &str, replace_partial: bool) -> Result<Reply> {
        let status = self.status().await;
        let Reply::Diff {
            file_revision: Some(file_revision),
            ..
        } = self.diff(&status, path, Side::Worktree).await?
        else {
            panic!("expected a working tree revision");
        };
        self.call(Action::Stage {
            path: path.into(),
            revision: status.revision,
            file_revision,
            replace_partial,
        })
        .await
    }

    async fn unstage(&self, status: Status, path: &str) -> Status {
        mutation(
            self.call(Action::Unstage {
                paths: vec![path.into()],
                revision: status.revision,
            })
            .await
            .unwrap(),
        )
    }

    async fn commit(&self, status: &Status, paths: &[&str]) -> Result<Reply> {
        self.call(commit_action(status, paths)).await
    }
}

fn commit_action(status: &Status, paths: &[&str]) -> Action {
    Action::Commit {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        revision: status.revision.clone(),
        message: "Execute fixture revision\n\nA literal message.".into(),
    }
}

fn mutation(reply: Reply) -> Status {
    let Reply::Mutation {
        status: Some(status),
        effect: Effect::Applied,
        issue: None,
        ..
    } = reply
    else {
        panic!("expected applied mutation: {reply:?}")
    };
    status
}

fn entry<'a>(status: &'a Status, name: &str) -> &'a Entry {
    status
        .entries
        .iter()
        .find(|entry| entry.path == name)
        .expect("file is listed")
}

#[tokio::test]
async fn status_and_diffs_cover_unborn_text_binary_and_deletion() {
    let fixture = Fixture::new();
    fixture.write("one.yml", b"example text\n");
    fixture.write("binary.dat", b"\0\x01\x02");
    fixture.write(".gitignore", b"ignored.txt\n");
    fixture.write("ignored.txt", b"ignored\n");
    let status = fixture.status().await;
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(status.head_oid.is_none());
    assert_eq!(status.repo_root, fixture.root.to_str().unwrap());
    assert_eq!(entry(&status, "one.yml").worktree, '?');
    assert!(
        !status
            .entries
            .iter()
            .any(|entry| entry.path == "ignored.txt")
    );

    let Reply::Diff {
        text: Some(text),
        file_revision: Some(_),
        ..
    } = fixture
        .diff(&status, "one.yml", Side::Worktree)
        .await
        .unwrap()
    else {
        panic!("expected text diff")
    };
    assert!(text.contains("+example text\n"));
    assert!(matches!(
        fixture
            .diff(&status, "binary.dat", Side::Worktree)
            .await
            .unwrap(),
        Reply::Diff {
            binary: true,
            text: None,
            ..
        }
    ));
    assert!(!fixture.root.join(".git/index").exists());

    let status = mutation(fixture.prepare("one.yml", false).await.unwrap());
    let original = fixture.index();
    let Reply::Diff {
        text: Some(text),
        file_revision: None,
        ..
    } = fixture.diff(&status, "one.yml", Side::Index).await.unwrap()
    else {
        panic!("expected staged diff")
    };
    assert!(text.contains("+example text\n"));
    assert_eq!(fixture.index(), original);
    mutation(fixture.commit(&status, &["one.yml"]).await.unwrap());

    fs::remove_file(fixture.collection.join("one.yml")).unwrap();
    let status = fixture.status().await;
    let Reply::Diff {
        text: Some(text), ..
    } = fixture
        .diff(&status, "one.yml", Side::Worktree)
        .await
        .unwrap()
    else {
        panic!("expected removal diff")
    };
    assert!(text.contains("-example text\n"));
    assert_eq!(fixture.index(), original);
    assert!(!fixture.collection.join("one.yml").exists());
}

#[tokio::test]
async fn stage_paths_adds_the_exact_batch_and_keeps_existing_index_versions() {
    let fixture = Fixture::new();
    for name in ["modified.yml", "deleted.yml", "partial.yml"] {
        fixture.write(name, b"original\n");
    }
    fixture.git(&["add", "--", "collection"]);
    fixture.git(&["commit", "-qm", "initial"]);
    fixture.write("modified.yml", b"new content\n");
    fs::remove_file(fixture.collection.join("deleted.yml")).unwrap();
    fixture.write("partial.yml", b"index version\n");
    fixture.git(&["add", "--", "collection/partial.yml"]);
    fixture.write("partial.yml", b"worktree version\n");
    fixture.write("unselected.yml", b"unselected\n");
    fs::write(fixture.root.join("outside.yml"), b"outside\n").unwrap();
    fixture.git(&["add", "--", "outside.yml"]);
    let name = if cfg!(windows) {
        "-with space-é.yml"
    } else {
        "-with space-é\"\\\tline\nbreak.yml"
    };
    fixture.write(name, b"added in the batch\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("modified.yml", fixture.collection.join("link.yml")).unwrap();

    let status = fixture.status().await;
    #[cfg(unix)]
    assert!(
        entry(&status, "link.yml")
            .blocked_reason
            .unwrap()
            .contains("symbolic link")
    );
    let original = fixture.index();
    let rejected = fixture
        .call(Action::StagePaths {
            paths: vec![name.into(), "partial.yml".into()],
            revision: status.revision.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(rejected.code, "stale-state");
    assert_eq!(fixture.index(), original);

    let reply = fixture
        .call(Action::StagePaths {
            paths: [name, "modified.yml", "deleted.yml"]
                .map(str::to_owned)
                .into(),
            revision: status.revision,
        })
        .await
        .unwrap();
    assert!(matches!(
        reply,
        Reply::Mutation {
            selection_stable: true,
            ..
        }
    ));
    let status = mutation(reply);
    assert_eq!(entry(&status, name).index, 'A');
    assert_eq!(entry(&status, "modified.yml").index, 'M');
    assert_eq!(entry(&status, "deleted.yml").index, 'D');
    assert_eq!(entry(&status, "unselected.yml").index, '.');
    assert_eq!(entry(&status, "partial.yml").worktree, 'M');
    assert_eq!(status.outside_staged_count, 1);
    assert_eq!(
        fixture.git(&["show", ":collection/partial.yml"]),
        b"index version\n"
    );
    assert_eq!(
        fixture.git(&["show", &format!(":collection/{name}")]),
        b"added in the batch\n"
    );
    assert_eq!(fixture.git(&["show", ":outside.yml"]), b"outside\n");

    let status = mutation(
        fixture
            .call(Action::Unstage {
                paths: [name, "modified.yml", "deleted.yml", "partial.yml"]
                    .map(str::to_owned)
                    .into(),
                revision: status.revision,
            })
            .await
            .unwrap(),
    );
    for (path, worktree) in [
        (name, '?'),
        ("modified.yml", 'M'),
        ("deleted.yml", 'D'),
        ("partial.yml", 'M'),
    ] {
        assert_eq!(
            (entry(&status, path).index, entry(&status, path).worktree),
            ('.', worktree)
        );
    }
    assert_eq!(
        fs::read(fixture.collection.join(name)).unwrap(),
        b"added in the batch\n"
    );
    assert_eq!(
        fs::read(fixture.collection.join("modified.yml")).unwrap(),
        b"new content\n"
    );
    assert_eq!(
        fs::read(fixture.collection.join("partial.yml")).unwrap(),
        b"worktree version\n"
    );
    assert!(!fixture.collection.join("deleted.yml").exists());
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"outside.yml\n"
    );
    assert_eq!(fixture.git(&["show", ":outside.yml"]), b"outside\n");
    #[cfg(unix)]
    {
        fixture.git(&["add", "--", "collection/link.yml"]);
        let status = fixture.status().await;
        let link = entry(&status, "link.yml");
        assert_eq!(link.index, 'A');
        assert!(link.blocked_reason.unwrap().contains("symbolic link"));
    }
}

#[tokio::test]
async fn unstage_paths_before_the_first_commit_keeps_every_file_on_disk() {
    let fixture = Fixture::new();
    fixture.write("one", b"new one\n");
    fixture.write("two", b"new two\n");
    fixture.git(&["add", "--", "collection"]);
    let status = fixture.status().await;
    let status = mutation(
        fixture
            .call(Action::Unstage {
                paths: vec!["one".into(), "two".into()],
                revision: status.revision,
            })
            .await
            .unwrap(),
    );
    assert!(status.head_oid.is_none());
    assert!(
        status
            .entries
            .iter()
            .all(|entry| entry.index == '.' && entry.worktree == '?')
    );
    assert!(fixture.git(&["ls-files"]).is_empty());
    assert_eq!(
        fs::read(fixture.collection.join("one")).unwrap(),
        b"new one\n"
    );
    assert_eq!(
        fs::read(fixture.collection.join("two")).unwrap(),
        b"new two\n"
    );
}

#[tokio::test]
async fn unstage_rejects_restoring_a_file_over_an_unselected_staged_child() {
    let fixture = Fixture::new();
    fixture.write("node", b"original file\n");
    fixture.git(&["add", "--", "collection"]);
    fixture.git(&["commit", "-qm", "initial"]);
    let node = fixture.collection.join("node");
    fs::remove_file(&node).unwrap();
    fs::create_dir(&node).unwrap();
    fixture.write("node/child", b"staged child\n");
    fixture.git(&["add", "-A", "--", "collection"]);
    fs::remove_file(node.join("child")).unwrap();
    fs::remove_dir(&node).unwrap();
    let status = fixture.status().await;
    let original = fixture.index();

    let reply = fixture
        .call(Action::Unstage {
            paths: vec!["node".into()],
            revision: status.revision,
        })
        .await
        .unwrap();
    assert!(matches!(
        reply,
        Reply::Mutation {
            effect: Effect::NotApplied,
            ..
        }
    ));
    assert_eq!(fixture.index(), original);
    assert_eq!(
        fixture.git(&["show", ":collection/node/child"]),
        b"staged child\n"
    );
    assert!(!node.exists());
}

#[tokio::test]
async fn stage_unstage_and_commit_preserve_partial_and_unselected_files() {
    let fixture = Fixture::new();
    let name = if cfg!(windows) {
        "-with space-é.yml"
    } else {
        "-with space-é\tline\nbreak.yml"
    };
    fixture.write(name, b"first\n");
    fixture.write("unselected.yml", b"untouched\n");
    let status = mutation(fixture.prepare(name, false).await.unwrap());
    let status = fixture.unstage(status, name).await;
    assert_eq!(entry(&status, name).worktree, '?');
    assert_eq!(fs::read(fixture.collection.join(name)).unwrap(), b"first\n");

    mutation(fixture.prepare(name, false).await.unwrap());
    fixture.write(name, b"draft on disk\n");
    assert_eq!(
        fixture.prepare(name, false).await.unwrap_err().code,
        "invalid-input"
    );
    let status = fixture.status().await;
    assert_eq!(entry(&status, name).index, 'A');
    assert_eq!(entry(&status, name).worktree, 'M');
    let index = fixture.index();
    assert_eq!(
        fixture
            .commit(&status, &[name, name])
            .await
            .unwrap_err()
            .code,
        "invalid-input"
    );
    let reply = fixture.commit(&status, &[name]).await.unwrap();
    let Reply::Mutation {
        effect: Effect::Applied,
        oid: Some(first),
        status: Some(status),
        ..
    } = reply
    else {
        panic!("commit failed: {reply:?}")
    };
    assert_eq!(
        fixture.git(&["rev-parse", "HEAD"]).trim_ascii(),
        first.as_bytes()
    );
    assert_eq!(
        fixture.git(&["ls-tree", "-r", "-z", "--name-only", "HEAD"]),
        format!("collection/{name}\0").as_bytes()
    );
    assert_eq!(
        fixture.git(&["show", &format!("HEAD:collection/{name}")]),
        b"first\n"
    );
    assert_eq!(fixture.index(), index);
    assert_eq!(
        fs::read(fixture.collection.join(name)).unwrap(),
        b"draft on disk\n"
    );
    assert_eq!(entry(&status, "unselected.yml").worktree, '?');

    mutation(fixture.prepare(name, false).await.unwrap());
    fixture.write(name, b"replacement\n");
    let status = mutation(fixture.prepare(name, true).await.unwrap());
    assert_eq!(entry(&status, name).worktree, '.');
    let status = fixture.unstage(status, name).await;
    assert_eq!(entry(&status, name).index, '.');
    assert_eq!(
        fs::read(fixture.collection.join(name)).unwrap(),
        b"replacement\n"
    );
    let status = mutation(fixture.prepare(name, false).await.unwrap());
    mutation(fixture.commit(&status, &[name]).await.unwrap());
    assert_eq!(
        fixture.git(&["rev-parse", "HEAD^"]).trim_ascii(),
        first.as_bytes()
    );
    assert_eq!(
        fixture.git(&["show", &format!("HEAD:collection/{name}")]),
        b"replacement\n"
    );

    fs::remove_file(fixture.collection.join(name)).unwrap();
    let status = mutation(fixture.prepare(name, false).await.unwrap());
    assert_eq!(entry(&status, name).index, 'D');
    let status = fixture.unstage(status, name).await;
    assert_eq!(entry(&status, name).worktree, 'D');
    assert!(!fixture.collection.join(name).exists());
}

#[tokio::test]
async fn rejects_stale_scope_and_omitted_staged_files_without_mutating() {
    let fixture = Fixture::new();
    fixture.write("one", b"initial\n");
    fixture.write("two", b"two\n");
    let status = fixture.status().await;
    let Reply::Diff {
        file_revision: Some(file_revision),
        ..
    } = fixture.diff(&status, "one", Side::Worktree).await.unwrap()
    else {
        panic!("expected file revision")
    };
    fixture.write("one", b"changed without changing status letters\n");
    assert_eq!(
        fixture
            .call(Action::Stage {
                path: "one".into(),
                revision: status.revision,
                file_revision,
                replace_partial: false
            })
            .await
            .unwrap_err()
            .code,
        "stale-state"
    );
    assert!(!fixture.root.join(".git/index").exists());
    let old = mutation(fixture.prepare("one", false).await.unwrap());
    mutation(fixture.prepare("two", false).await.unwrap());
    assert_eq!(
        fixture.commit(&old, &["one"]).await.unwrap_err().code,
        "stale-state"
    );
    let status = fixture.status().await;
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "selection-mismatch"
    );

    let status = fixture.unstage(status, "two").await;
    assert_eq!(entry(&status, "one").index, 'A');
    fs::write(fixture.root.join("sibling-private.yml"), b"sibling\n").unwrap();
    fixture.git(&["add", "--", "sibling-private.yml"]);
    let status = fixture.status().await;
    let index = fixture.index();
    assert_eq!(status.outside_staged_count, 1);
    assert!(
        !serde_json::to_string(&status)
            .unwrap()
            .contains("sibling-private")
    );
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "selection-mismatch"
    );
    for path in [
        "../sibling-private.yml",
        ".git/config",
        "one/../one",
        "/tmp/one",
        "sibling-private.yml",
    ] {
        assert_eq!(
            fixture
                .diff(&status, path, Side::Index)
                .await
                .unwrap_err()
                .code,
            "invalid-path"
        );
    }
    assert_eq!(fixture.index(), index);
}

#[tokio::test]
async fn rejects_unavailable_detached_conflicted_locked_and_missing_identity() {
    let fixture = Fixture::new();
    let external = tempfile::tempdir().unwrap();
    let path = external.path().canonicalize().unwrap();
    assert_eq!(
        run(
            &path,
            Action::Status,
            CancellationToken::new(),
            &fixture.executable
        )
        .await
        .unwrap_err()
        .code,
        "not-repository"
    );
    assert_eq!(
        run(
            &fixture.collection,
            Action::Status,
            CancellationToken::new(),
            &path.join("absent-git")
        )
        .await
        .unwrap_err()
        .code,
        "executable-unavailable"
    );

    fixture.write("one", b"first\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    fixture.git(&["config", "user.email", ""]);
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "identity"
    );
    fixture.git(&["config", "user.email", "fixture@example.invalid"]);

    fs::write(fixture.root.join(".git/index.lock"), b"held").unwrap();
    let index = fixture.index();
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "busy"
    );
    assert_eq!(
        fs::read(fixture.root.join(".git/index.lock")).unwrap(),
        b"held"
    );
    fs::remove_file(fixture.root.join(".git/index.lock")).unwrap();
    assert_eq!(fixture.index(), index);

    mutation(fixture.commit(&status, &["one"]).await.unwrap());
    fixture.git(&["checkout", "--detach", "-q"]);
    fixture.write("one", b"detached version\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "unsupported"
    );

    fixture.git(&["restore", "--staged", "--worktree", "--", "collection/one"]);
    fixture.git(&["switch", "main"]);
    fixture.git(&["switch", "-c", "second"]);
    fixture.write("one", b"second version\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    mutation(fixture.commit(&status, &["one"]).await.unwrap());
    fixture.git(&["switch", "main"]);
    fixture.write("one", b"main version\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    mutation(fixture.commit(&status, &["one"]).await.unwrap());
    let merge = Command::new(&fixture.executable)
        .current_dir(&fixture.root)
        .args(["merge", "--no-edit", "second"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let conflicted = fixture.status().await;
    assert!(entry(&conflicted, "one").conflict);
    assert_eq!(
        fixture
            .commit(&conflicted, &["one"])
            .await
            .unwrap_err()
            .code,
        "conflict"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn repository_helpers_and_symlinks_are_never_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    fixture.write("one", b"text\n");
    fixture.write("outside", b"file\n");
    symlink(
        fixture.collection.join("outside"),
        fixture.collection.join("link"),
    )
    .unwrap();
    let hook = fixture.root.join(".git/hooks/pre-commit");
    fs::write(&hook, b"#!/bin/sh\nprintf hook > SHOULD_NOT_EXIST\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fixture.git(&[
        "config",
        "core.fsmonitor",
        "printf fsmonitor > SHOULD_NOT_EXIST",
    ]);
    fixture.git(&[
        "config",
        "core.sshCommand",
        "printf helper > SHOULD_NOT_EXIST",
    ]);
    fixture.git(&["config", "diff.external", "printf diff > SHOULD_NOT_EXIST"]);
    fixture.git(&[
        "config",
        "diff.fixture.textconv",
        "printf textconv > SHOULD_NOT_EXIST",
    ]);
    fixture.write(".gitattributes", b"one diff=fixture\n");
    let status = fixture.status().await;
    assert_eq!(
        fixture
            .diff(&status, "link", Side::Worktree)
            .await
            .unwrap_err()
            .code,
        "invalid-path"
    );
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    assert!(
        matches!(fixture.diff(&status, "one", Side::Index).await.unwrap(), Reply::Diff { text: Some(text), .. } if text.contains("+text"))
    );
    assert_eq!(
        fixture.commit(&status, &["one"]).await.unwrap_err().code,
        "unsupported"
    );

    fs::remove_file(hook).unwrap();
    fixture.git(&[
        "config",
        "filter.fixture.clean",
        "printf filter > SHOULD_NOT_EXIST",
    ]);
    fixture.write(".gitattributes", b"one filter=fixture\n");
    assert_eq!(
        fixture.call(Action::Status).await.unwrap_err().code,
        "unsupported"
    );
    assert!(!fixture.root.join("SHOULD_NOT_EXIST").exists());

    let metadata = tempfile::tempdir().unwrap();
    let linked = metadata.path().canonicalize().unwrap();
    fs::write(linked.join(".git"), b"gitdir: elsewhere\n").unwrap();
    assert_eq!(
        run(
            &linked,
            Action::Status,
            CancellationToken::new(),
            &fixture.executable
        )
        .await
        .unwrap_err()
        .code,
        "unsupported"
    );
}

#[cfg(unix)]
fn wrapper(fixture: &Fixture, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = fixture.root.join(".git/fixture-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\n[ \"$1\" = --fixture-check ] && exit 0\nreal='{}'\n{script}\nexec \"$real\" \"$@\"\n",
            fixture.executable.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    #[cfg(target_os = "linux")]
    // A concurrent fork can briefly hold the script's writable descriptor after fs::write.
    for attempt in 0..=100 {
        match Command::new(&path).arg("--fixture-check").status() {
            Ok(status) if status.success() => break,
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 100 =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => panic!("Git fixture wrapper could not start: {result:?}"),
        }
    }
    path
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_reaps_process_and_reconciles_before_and_after_ref_update() {
    let fixture = Fixture::new();
    fixture.write("one", b"to commit\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    let index = fixture.index();
    for publish in [false, true] {
        let marker = fixture.root.join(".git/at-publish");
        let run_real = if publish {
            "\"$real\" \"$@\" || exit $?"
        } else {
            ":"
        };
        let executable = wrapper(
            &fixture,
            &format!(
                r#"for arg in "$@"; do
                if [ "$arg" = update-ref ]; then
                    {run_real}
                    printf '%s' "$$" > .git/at-publish
                    exec /bin/sleep 25
                fi
            done"#
            ),
        );
        let token = CancellationToken::new();
        let cancel = token.clone();
        let stopped = marker.clone();
        let (mutated, pid) = tokio::join!(
            run(
                &fixture.collection,
                commit_action(&status, &["one"]),
                token,
                &executable
            ),
            async {
                let pid = tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if let Ok(pid) = fs::read_to_string(&stopped)
                            && !pid.is_empty()
                        {
                            break pid;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await;
                cancel.cancel();
                pid.unwrap()
            }
        );
        let Reply::Mutation {
            effect,
            issue: Some(error),
            oid,
            ..
        } = mutated.unwrap()
        else {
            panic!("expected cancellation with known outcome")
        };
        assert_eq!(error.code, "cancelled");
        assert_eq!(
            effect,
            if publish {
                Effect::Applied
            } else {
                Effect::NotApplied
            }
        );
        assert_eq!(oid.is_some(), publish);
        assert_eq!(fixture.index(), index);
        assert_eq!(
            fs::read(fixture.collection.join("one")).unwrap(),
            b"to commit\n"
        );
        assert!(
            !Command::new("/bin/sh")
                .args(["-c", "kill -0 \"$1\" 2>/dev/null", "test", &pid])
                .status()
                .unwrap()
                .success()
        );
        fs::remove_file(marker).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn process_timeout_output_limit_and_sanitized_failure() {
    let fixture = Fixture::new();
    let hooks = tempfile::tempdir().unwrap();
    let executable = wrapper(&fixture, "exec /bin/sleep 25");
    let git = process::Git::new(
        &executable,
        &fixture.root,
        hooks.path(),
        CancellationToken::new(),
        Duration::from_millis(50),
    );
    assert_eq!(
        git.run(&["status"], None, None).await.err().unwrap().code,
        "timeout"
    );

    let executable = wrapper(&fixture, "exec /usr/bin/head -c 2097153 /dev/zero");
    let git = process::Git::new(
        &executable,
        &fixture.root,
        hooks.path(),
        CancellationToken::new(),
        Duration::from_secs(2),
    );
    assert_eq!(
        git.run(&["status"], None, None).await.err().unwrap().code,
        "limit"
    );

    let executable = wrapper(&fixture, "printf 'private-fixture-content' >&2; exit 7");
    let git = process::Git::new(
        &executable,
        &fixture.root,
        hooks.path(),
        CancellationToken::new(),
        Duration::from_secs(2),
    );
    let error = git.read(&["status"]).await.unwrap_err();
    assert_eq!(error.code, "process-failed");
    assert!(
        !serde_json::to_string(&error)
            .unwrap()
            .contains("private-fixture-content")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stage_paths_rejects_any_disk_change_before_publishing_the_batch() {
    let fixture = Fixture::new();
    fixture.write("base.yml", b"original\n");
    fixture.git(&["add", "--", "collection/base.yml"]);
    fixture.git(&["commit", "-qm", "initial"]);
    fixture.write("one.yml", b"selected one\n");
    fixture.write("two.yml", b"selected two\n");
    let status = fixture.status().await;
    let original = fixture.index();
    let executable = wrapper(
        &fixture,
        r#"for arg in "$@"; do
            if [ "$arg" = add ]; then
                "$real" "$@" || exit $?
                printf 'edited outside the panel\n' > collection/two.yml
                exit 0
            fi
        done"#,
    );
    let reply = run(
        &fixture.collection,
        Action::StagePaths {
            paths: vec!["one.yml".into(), "two.yml".into()],
            revision: status.revision,
        },
        CancellationToken::new(),
        &executable,
    )
    .await
    .unwrap();
    assert!(matches!(
        reply,
        Reply::Mutation {
            effect: Effect::NotApplied,
            issue: Some(Error {
                code: "stale-state",
                ..
            }),
            ..
        }
    ));
    assert_eq!(fixture.index(), original);
    assert!(!fixture.root.join(".git/index.lock").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn concurrent_staging_between_revalidation_and_publication_preserves_external_index() {
    let fixture = Fixture::new();
    fixture.write("one", b"reviewed bytes\n");
    let status = fixture.status().await;
    let Reply::Diff {
        file_revision: Some(file_revision),
        ..
    } = fixture.diff(&status, "one", Side::Worktree).await.unwrap()
    else {
        panic!("expected file revision");
    };
    let executable = wrapper(
        &fixture,
        r#"for arg in "$@"; do
            if [ "$arg" = add ]; then
                "$real" "$@" || exit $?
                : > .git/after-private-add
                exit 0
            fi
            if [ "$arg" = hash-object ] && [ -f .git/after-private-add ]; then
                "$real" "$@" || exit $?
                oid=$(printf 'external bytes\n' | "$real" hash-object -w --stdin) || exit $?
                "$real" update-index --add --cacheinfo "100644,$oid,collection/one" || exit $?
                exit 0
            fi
        done"#,
    );
    let action = Action::Stage {
        path: "one".into(),
        revision: status.revision,
        file_revision,
        replace_partial: false,
    };
    let reply = run(
        &fixture.collection,
        action,
        CancellationToken::new(),
        &executable,
    )
    .await
    .unwrap();
    assert!(matches!(
        reply,
        Reply::Mutation {
            effect: Effect::NotApplied,
            issue: Some(Error {
                code: "stale-state",
                ..
            }),
            ..
        }
    ));
    assert_eq!(
        fixture.git(&["show", ":collection/one"]),
        b"external bytes\n"
    );
    assert_eq!(
        fs::read(fixture.collection.join("one")).unwrap(),
        b"reviewed bytes\n"
    );
    assert!(!fixture.root.join(".git/index.lock").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn global_filter_configuration_allows_ordinary_paths_without_running_the_filter() {
    let fixture = Fixture::new();
    fixture.write("ordinary", b"ordinary\n");
    fixture.write("asset", b"content\n");
    fixture.write(".gitattributes", b"asset filter=fixture\n");
    fixture.git(&[
        "config",
        "--file",
        ".git/fixture-global",
        "filter.fixture.clean",
        "printf filter > SHOULD_NOT_EXIST",
    ]);
    fixture.git(&[
        "config",
        "--file",
        ".git/fixture-global",
        "filter.fixture.required",
        "true",
    ]);
    let executable = wrapper(&fixture, "export GIT_CONFIG_GLOBAL=.git/fixture-global");
    let Reply::Status { status } = run(
        &fixture.collection,
        Action::Status,
        CancellationToken::new(),
        &executable,
    )
    .await
    .unwrap() else {
        panic!("expected status");
    };
    assert!(entry(&status, "ordinary").blocked_reason.is_none());
    assert!(
        entry(&status, "asset")
            .blocked_reason
            .unwrap()
            .contains("Git filter")
    );
    assert!(!fixture.root.join("SHOULD_NOT_EXIST").exists());
}

#[tokio::test]
async fn changing_head_after_review_requires_refresh_even_with_the_same_index() {
    let fixture = Fixture::new();
    fixture.write("one", b"initial\n");
    let status = mutation(fixture.prepare("one", false).await.unwrap());
    mutation(fixture.commit(&status, &["one"]).await.unwrap());

    fixture.write("one", b"reviewed change\n");
    let reviewed = mutation(fixture.prepare("one", false).await.unwrap());
    let index = fixture.index();
    fixture.git(&["branch", "other"]);
    fixture.git(&["symbolic-ref", "HEAD", "refs/heads/other"]);

    assert_eq!(
        fixture.commit(&reviewed, &["one"]).await.unwrap_err().code,
        "stale-state"
    );
    assert_eq!(
        fixture.git(&["rev-parse", "refs/heads/main"]),
        fixture.git(&["rev-parse", "refs/heads/other"])
    );
    assert_eq!(fixture.index(), index);
    assert_eq!(
        fs::read(fixture.collection.join("one")).unwrap(),
        b"reviewed change\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn only_a_confirmed_index_update_keeps_the_commit_selection() {
    let fixture = Fixture::new();
    fixture.write("already", b"first\n");
    fixture.write("one", b"selected\n");
    fixture.write("other", b"external\n");
    let first = fixture.prepare("already", false).await.unwrap();
    assert!(matches!(
        first,
        Reply::Mutation {
            selection_stable: true,
            ..
        }
    ));
    let status = mutation(first);
    let Reply::Diff {
        file_revision: Some(file_revision),
        ..
    } = fixture.diff(&status, "one", Side::Worktree).await.unwrap()
    else {
        panic!("expected a working tree revision");
    };
    let executable = wrapper(
        &fixture,
        r#"for arg in "$@"; do
            if [ "$arg" = add ]; then
                "$real" "$@" || exit $?
                : > .git/selection-stage-started
                exit 0
            fi
            if [ "$arg" = config ] && [ -f .git/selection-stage-started ] &&
                "$real" ls-files --error-unmatch -- collection/one >/dev/null 2>&1; then
                "$real" add -- collection/other || exit $?
                rm .git/selection-stage-started
            fi
        done"#,
    );
    let result = run(
        &fixture.collection,
        Action::Stage {
            path: "one".into(),
            revision: status.revision,
            file_revision,
            replace_partial: false,
        },
        CancellationToken::new(),
        &executable,
    )
    .await
    .unwrap();
    assert!(matches!(
        result,
        Reply::Mutation {
            effect: Effect::Applied,
            selection_stable: false,
            ..
        }
    ));
    let status = mutation(result);
    assert_eq!(entry(&status, "one").index, 'A');
    assert_eq!(entry(&status, "other").index, 'A');
}

struct SyncFixture {
    work: Fixture,
    _remotes: TempDir,
    remote: PathBuf,
}

impl SyncFixture {
    fn new() -> Self {
        let work = Fixture::new();
        let remotes = tempfile::tempdir().unwrap();
        // Git for Windows expects a drive path rather than Rust's verbatim path.
        let remote = remotes.path().join("remote");
        work.git(&["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
        work.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        work.write("request.yml", b"base\n");
        work.git(&["add", "--all"]);
        work.git(&["commit", "-m", "Initial revision"]);
        Self {
            work,
            _remotes: remotes,
            remote,
        }
    }

    async fn call(&self, action: Action) -> Result<Reply> {
        self.work.root_call(action).await
    }

    async fn status(&self) -> Status {
        let Reply::Status { status } = self.call(Action::Status).await.unwrap() else {
            panic!("expected status");
        };
        status
    }

    fn peer(&self) -> Fixture {
        let peer = Fixture::new();
        peer.git(&["remote", "add", "origin", self.remote.to_str().unwrap()]);
        peer.git(&["fetch", "origin"]);
        peer.git(&["reset", "--hard", "origin/main"]);
        peer
    }

    async fn publish(&self, branch: &str, revision: String) -> Status {
        let (status, changed) = synced(
            self.call(Action::Push {
                remote: "origin".into(),
                destination: branch.into(),
                revision,
            })
            .await,
        );
        assert!(!changed);
        status
    }
}

fn synced(reply: Result<Reply>) -> (Status, bool) {
    let reply = reply.unwrap();
    let Reply::Sync {
        status: Some(status),
        issue: None,
        worktree_changed,
    } = reply
    else {
        panic!("expected successful sync: {reply:?}");
    };
    (status, worktree_changed)
}

fn sync_error(reply: Result<Reply>) -> Error {
    match reply {
        Err(error)
        | Ok(Reply::Sync {
            issue: Some(error), ..
        }) => error,
        reply => panic!("expected blocked sync: {reply:?}"),
    }
}

#[tokio::test]
async fn sync_branches_create_switch_and_keep_dirty_or_ignored_files() {
    let fixture = SyncFixture::new();
    let start = fixture.status().await;
    assert_eq!(
        start
            .sync
            .unwrap()
            .branches
            .iter()
            .map(|branch| branch.name.as_str())
            .collect::<Vec<_>>(),
        ["main"]
    );
    let create = |revision| Action::SwitchBranch {
        branch: "feature/new".into(),
        create: true,
        revision,
    };
    let switch = |revision| Action::SwitchBranch {
        branch: "main".into(),
        create: false,
        revision,
    };
    assert_eq!(
        sync_error(
            fixture
                .work
                .call(create(fixture.work.status().await.sync_revision))
                .await
        )
        .code,
        "repository-root"
    );
    fixture.work.write("request.yml", b"staged\n");
    fixture.work.git(&["add", "--all"]);
    fixture.work.write("request.yml", b"working\n");
    fixture.work.write("untracked.yml", b"mine\n");
    fs::write(
        fixture.work.root.join(".git/info/exclude"),
        "collection/ignored.yml\n",
    )
    .unwrap();
    fixture.work.write("ignored.yml", b"ignored\n");
    let files = fixture.work.git(&["status", "--porcelain", "--ignored"]);
    let index = fixture.work.git(&["ls-files", "--stage"]);
    let (feature, changed) = synced(
        fixture
            .call(create(fixture.status().await.sync_revision))
            .await,
    );
    assert!(changed);
    assert_eq!(feature.branch.as_deref(), Some("feature/new"));
    assert_eq!(feature.head_oid, start.head_oid);
    assert_eq!(
        feature
            .sync
            .unwrap()
            .branches
            .iter()
            .map(|branch| branch.name.as_str())
            .collect::<Vec<_>>(),
        ["feature/new", "main"]
    );
    assert_eq!(
        sync_error(fixture.call(create(feature.sync_revision.clone())).await).code,
        "branch-exists"
    );
    assert_eq!(
        sync_error(
            fixture
                .call(Action::SwitchBranch {
                    branch: "not valid".into(),
                    create: true,
                    revision: feature.sync_revision.clone(),
                })
                .await
        )
        .code,
        "invalid-branch"
    );
    assert_eq!(fixture.status().await.branch, feature.branch);
    let (main, changed) = synced(fixture.call(switch(feature.sync_revision)).await);
    assert!(changed);
    assert_eq!(main.branch.as_deref(), Some("main"));
    assert_eq!(fixture.work.git(&["ls-files", "--stage"]), index);
    assert_eq!(
        fixture.work.git(&["status", "--porcelain", "--ignored"]),
        files
    );
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"working\n"
    );
    assert_eq!(
        fixture.work.git(&["show", ":collection/request.yml"]),
        b"staged\n"
    );
}

#[tokio::test]
async fn sync_switch_preserves_compatible_edits_and_refuses_overwrites_or_occupied_branch() {
    let fixture = SyncFixture::new();
    fixture.work.git(&["switch", "-c", "other"]);
    fixture.work.write("request.yml", b"other version\n");
    fixture.work.write("new.yml", b"tracked on other\n");
    fixture.work.git(&["add", "--all"]);
    fixture.work.git(&["commit", "-m", "Different files"]);
    fixture.work.git(&["switch", "main"]);
    let switch = |revision| Action::SwitchBranch {
        branch: "other".into(),
        create: false,
        revision,
    };

    for ignored in [false, true] {
        if ignored {
            fs::write(
                fixture.work.root.join(".git/info/exclude"),
                "collection/new.yml\n",
            )
            .unwrap();
        }
        fixture.work.write("new.yml", b"local new file\n");
        let reply = fixture
            .call(switch(fixture.status().await.sync_revision))
            .await;
        assert!(matches!(
            reply,
            Ok(Reply::Sync {
                worktree_changed: false,
                ..
            })
        ));
        assert_eq!(sync_error(reply).code, "checkout-overwrite");
        assert_eq!(
            fs::read(fixture.work.collection.join("new.yml")).unwrap(),
            b"local new file\n"
        );
        fs::remove_file(fixture.work.collection.join("new.yml")).unwrap();
    }
    fixture.work.write("request.yml", b"local edit\n");
    for staged in [false, true] {
        if staged {
            fixture.work.git(&["add", "--all"]);
        }
        let status = fixture.status().await;
        let reply = fixture.call(switch(status.sync_revision)).await;
        assert!(matches!(
            reply,
            Ok(Reply::Sync {
                worktree_changed: false,
                ..
            })
        ));
        assert_eq!(sync_error(reply).code, "checkout-overwrite");
        assert_eq!(fixture.status().await.branch.as_deref(), Some("main"));
    }
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"local edit\n"
    );
    fixture.work.git(&[
        "restore",
        "--staged",
        "--worktree",
        "collection/request.yml",
    ]);

    let linked = fixture._remotes.path().join("linked");
    fixture
        .work
        .git(&["worktree", "add", linked.to_str().unwrap(), "other"]);
    assert_eq!(
        sync_error(
            fixture
                .call(switch(fixture.status().await.sync_revision))
                .await
        )
        .code,
        "branch-in-use"
    );
    fixture
        .work
        .git(&["worktree", "remove", linked.to_str().unwrap()]);
    fixture.work.write("unrelated.yml", b"keep me\n");
    fixture.work.git(&["add", "--all"]);
    let (status, changed) = synced(
        fixture
            .call(switch(fixture.status().await.sync_revision))
            .await,
    );
    assert!(changed);
    assert_eq!(status.branch.as_deref(), Some("other"));
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"other version\n"
    );
    assert_eq!(
        fixture.work.git(&["show", ":collection/unrelated.yml"]),
        b"keep me\n"
    );
}

#[tokio::test]
async fn sync_create_branch_on_initial_and_detached_head_and_block_ongoing_operations() {
    let fixture = Fixture::new();
    fixture.write("request.yml", b"first edit\n");
    fixture.git(&["add", "--all"]);
    let create = |branch: &str, revision| Action::SwitchBranch {
        branch: branch.into(),
        create: true,
        revision,
    };
    let Reply::Status { status } = fixture.root_call(Action::Status).await.unwrap() else {
        panic!("expected status");
    };
    let (initial, changed) = synced(
        fixture
            .root_call(create("initial", status.sync_revision))
            .await,
    );
    assert!(changed);
    assert_eq!(initial.branch.as_deref(), Some("initial"));
    assert!(initial.head_oid.is_none());
    assert_eq!(entry(&initial, "collection/request.yml").index, 'A');
    fixture.git(&["commit", "-m", "Initial"]);
    let head = fixture.git(&["rev-parse", "refs/heads/initial"]);
    fixture.git(&["switch", "--detach"]);
    fixture.write("request.yml", b"detached edit\n");
    let Reply::Status { status } = fixture.root_call(Action::Status).await.unwrap() else {
        panic!("expected status");
    };
    let (branch, changed) = synced(
        fixture
            .root_call(create("from-detached", status.sync_revision))
            .await,
    );
    assert!(changed);
    assert_eq!(branch.branch.as_deref(), Some("from-detached"));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(entry(&branch, "collection/request.yml").worktree, 'M');

    for marker in ["MERGE_HEAD", "rebase-merge"] {
        let path = fixture.root.join(".git").join(marker);
        if marker == "MERGE_HEAD" {
            fs::write(&path, &head).unwrap();
        } else {
            fs::create_dir(&path).unwrap();
        }
        let Reply::Status { status } = fixture.root_call(Action::Status).await.unwrap() else {
            panic!("expected status");
        };
        assert_eq!(
            sync_error(
                fixture
                    .root_call(create("blocked", status.sync_revision))
                    .await
            )
            .code,
            "conflict"
        );
        if path.is_dir() {
            fs::remove_dir(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
    assert_eq!(
        fixture.git(&["branch", "--show-current"]),
        b"from-detached\n"
    );
}

#[tokio::test]
async fn sync_lists_fetched_branches_by_remote_without_aliases() {
    let fixture = SyncFixture::new();
    let source = fixture.work._temporary.path().to_str().unwrap();
    let upstream = fixture._remotes.path().join("upstream");
    let upstream = upstream.to_str().unwrap();
    let origin = fixture.remote.to_str().unwrap();
    fixture
        .work
        .git(&["init", "--bare", "-b", "main", upstream]);
    fixture.work.git(&["remote", "add", "upstream", upstream]);
    // Seed the bare remotes without creating tracking refs in the checkout.
    fixture.work.git(&[
        "--git-dir",
        origin,
        "fetch",
        source,
        "refs/heads/main:refs/heads/main",
        "refs/heads/main:refs/heads/review/example-page",
    ]);
    fixture.work.git(&[
        "--git-dir",
        upstream,
        "fetch",
        source,
        "refs/heads/main:refs/heads/docs",
    ]);
    fixture
        .work
        .git(&["update-ref", "refs/remotes/unconfigured/stale", "HEAD"]);

    let before = fixture.status().await;
    assert!(before.sync.unwrap().remote_branches.unwrap().is_empty());
    let fetch = |remote: &str, prune, revision| Action::Fetch {
        remote: remote.into(),
        prune,
        revision,
    };
    let (first, changed) = synced(
        fixture
            .call(fetch("origin", false, before.sync_revision))
            .await,
    );
    assert!(!changed);
    fixture.work.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    let (fetched, changed) = synced(
        fixture
            .call(fetch("upstream", false, first.sync_revision))
            .await,
    );
    assert!(!changed);
    let groups = fetched.sync.unwrap().remote_branches.unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].remote, "origin");
    assert_eq!(groups[0].branches, ["main", "review/example-page"]);
    assert_eq!(groups[1].remote, "upstream");
    assert_eq!(groups[1].branches, ["docs"]);

    fixture.work.git(&[
        "--git-dir",
        origin,
        "update-ref",
        "-d",
        "refs/heads/review/example-page",
    ]);
    let (pruned, changed) = synced(
        fixture
            .call(fetch("origin", true, fetched.sync_revision))
            .await,
    );
    assert!(!changed);
    assert_eq!(pruned.branch.as_deref(), Some("main"));
    assert_eq!(pruned.head_oid, before.head_oid);
    let sync = pruned.sync.unwrap();
    assert_eq!(sync.branches.len(), 1);
    let groups = sync.remote_branches.unwrap();
    assert_eq!(groups[0].branches, ["main"]);
    assert_eq!(groups[1].branches, ["docs"]);
}

#[tokio::test]
async fn sync_prune_and_delete_remove_only_the_reviewed_branch_refs() {
    let fixture = SyncFixture::new();
    let work = &fixture.work;
    fixture
        .publish("main", fixture.status().await.sync_revision)
        .await;
    work.git(&["switch", "-c", "review/merged"]);
    work.write("request.yml", b"review version\n");
    work.git(&["commit", "-am", "Review changes"]);
    fixture
        .publish("review/merged", fixture.status().await.sync_revision)
        .await;
    work.git(&["switch", "main"]);
    work.git(&["merge", "--ff-only", "review/merged"]);
    work.git(&["tag", "keep-local"]);
    work.git(&["update-ref", "refs/remotes/backup/review/merged", "HEAD"]);
    work.git(&[
        "--git-dir",
        fixture.remote.to_str().unwrap(),
        "update-ref",
        "-d",
        "refs/heads/review/merged",
    ]);
    work.write("request.yml", b"unstaged edit\n");
    let index = work.index();
    let head = work.git(&["rev-parse", "HEAD"]);
    let fetch = |revision, prune| Action::Fetch {
        remote: "origin".into(),
        prune,
        revision,
    };
    let (fetched, changed) = synced(
        fixture
            .call(fetch(fixture.status().await.sync_revision, false))
            .await,
    );
    assert!(!changed);
    assert_eq!(
        work.git(&["rev-parse", "refs/remotes/origin/review/merged"]),
        head
    );
    let (pruned, changed) = synced(fixture.call(fetch(fetched.sync_revision, true)).await);
    assert!(!changed);
    let branch = pruned
        .sync
        .as_ref()
        .unwrap()
        .branches
        .iter()
        .find(|branch| branch.name == "review/merged")
        .unwrap();
    assert!(branch.upstream_gone && branch.merged && !branch.checked_out);
    assert!(
        work.git(&["for-each-ref", "refs/remotes/origin/review/merged"])
            .is_empty()
    );
    assert_eq!(
        work.git(&["rev-parse", "refs/remotes/backup/review/merged"]),
        head
    );
    let (deleted, changed) = synced(
        fixture
            .call(Action::DeleteBranch {
                branch: branch.name.clone(),
                oid: branch.oid.clone(),
                revision: pruned.sync_revision,
            })
            .await,
    );
    assert!(!changed);
    assert!(
        deleted
            .sync
            .unwrap()
            .branches
            .iter()
            .all(|branch| branch.name != "review/merged")
    );
    assert!(
        work.git(&["config", "--local", "--list"])
            .windows(b"branch.review/merged.".len())
            .all(|window| window != b"branch.review/merged.")
    );
    assert_eq!(work.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(work.git(&["rev-parse", "refs/tags/keep-local"]), head);
    assert_eq!(work.index(), index);
    assert_eq!(
        fs::read(work.collection.join("request.yml")).unwrap(),
        b"unstaged edit\n"
    );
}

#[tokio::test]
async fn sync_delete_branch_refuses_unmerged_checked_out_and_changed_tips() {
    let fixture = SyncFixture::new();
    let work = &fixture.work;
    work.git(&["switch", "-c", "review/unmerged"]);
    work.write("request.yml", b"unmerged revision\n");
    work.git(&["commit", "-am", "Unmerged branch"]);
    fixture
        .publish("review/unmerged", fixture.status().await.sync_revision)
        .await;
    work.git(&["switch", "main"]);
    work.git(&["commit", "--allow-empty", "-m", "Advance the base"]);
    work.git(&["branch", "review/stale"]);
    work.git(&["branch", "review/used"]);
    let linked = fixture._remotes.path().join("linked");
    work.git(&["worktree", "add", linked.to_str().unwrap(), "review/used"]);
    let reviewed = fixture.status().await;
    let delete = |name: &str| {
        let branch = reviewed
            .sync
            .as_ref()
            .unwrap()
            .branches
            .iter()
            .find(|branch| branch.name == name)
            .unwrap();
        Action::DeleteBranch {
            branch: name.into(),
            oid: branch.oid.clone(),
            revision: reviewed.sync_revision.clone(),
        }
    };
    assert_eq!(
        sync_error(fixture.call(delete("main")).await).code,
        "branch-in-use"
    );
    assert_eq!(
        sync_error(fixture.call(delete("review/used")).await).code,
        "branch-in-use"
    );
    assert_eq!(
        sync_error(fixture.call(delete("review/unmerged")).await).code,
        "branch-not-merged"
    );
    work.git(&["branch", "-f", "review/stale", "HEAD~1"]);
    assert_eq!(
        sync_error(fixture.call(delete("review/stale")).await).code,
        "stale-state"
    );
    assert_eq!(
        work.git(&["rev-parse", "refs/heads/review/stale"]),
        work.git(&["rev-parse", "HEAD~1"])
    );
    assert_eq!(fixture.status().await.sync.unwrap().branches.len(), 4);
}

#[tokio::test]
async fn sync_fetch_pull_and_explicit_push_refuse_to_overwrite_divergence() {
    let fixture = SyncFixture::new();
    let start = fixture.status().await;
    assert_eq!(start.upstream, None);
    let published = fixture.publish("main", start.sync_revision).await;
    assert_eq!(published.upstream.as_deref(), Some("origin/main"));
    let upstream = published.sync.unwrap().upstream.unwrap();
    assert_eq!(
        (upstream.remote.as_str(), upstream.branch.as_str()),
        ("origin", "main")
    );
    let initial_head = published.head_oid;
    let peer = fixture.peer();
    // Both the current file and one ignored file will change when pulling.
    peer.write("request.yml", b"remote revision\n");
    peer.write("local-only.yml", b"now tracked\n");
    peer.git(&["add", "--all"]);
    peer.git(&["commit", "-m", "Remote changes"]);
    peer.git(&["push", "origin", "main"]);
    let fetch = |revision| Action::Fetch {
        remote: "origin".into(),
        prune: false,
        revision,
    };
    let pull = |revision| Action::Pull { revision };
    fixture.work.write("request.yml", b"unstaged for review\n");
    let index = fixture.work.index();
    let (fetched, changed) = synced(
        fixture
            .call(fetch(fixture.status().await.sync_revision))
            .await,
    );
    assert!(!changed);
    assert_eq!((fetched.ahead, fetched.behind), (0, 1));
    assert_eq!(fetched.head_oid, initial_head);
    assert_eq!(fixture.work.index(), index);
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"unstaged for review\n"
    );
    assert_eq!(
        sync_error(fixture.call(pull(fetched.sync_revision)).await).code,
        "dirty-worktree"
    );
    fixture.work.git(&["restore", "collection/request.yml"]);
    fs::write(
        fixture.work.root.join(".git/info/exclude"),
        "collection/local-only.yml\n",
    )
    .unwrap();
    fixture.work.write("local-only.yml", b"mine\n");
    assert_eq!(
        sync_error(
            fixture
                .call(pull(fixture.status().await.sync_revision))
                .await
        )
        .code,
        "checkout-overwrite"
    );
    assert_eq!(
        fs::read(fixture.work.collection.join("local-only.yml")).unwrap(),
        b"mine\n"
    );
    fs::remove_file(fixture.work.collection.join("local-only.yml")).unwrap();
    let (fast_forward, changed) = synced(
        fixture
            .call(pull(fixture.status().await.sync_revision))
            .await,
    );
    assert!(changed);
    assert_eq!((fast_forward.ahead, fast_forward.behind), (0, 0));
    assert_ne!(fast_forward.head_oid, initial_head);
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"remote revision\n"
    );
    assert!(!synced(fixture.call(pull(fast_forward.sync_revision)).await).1);

    fixture.work.write("request.yml", b"local branch\n");
    fixture.work.git(&["commit", "-am", "Local commit"]);
    let ahead = fixture.status().await;
    let (unchanged, changed) = synced(fixture.call(pull(ahead.sync_revision)).await);
    assert!(!changed);
    assert_eq!((unchanged.ahead, unchanged.behind), (1, 0));
    assert_eq!(unchanged.head_oid, ahead.head_oid);
    peer.write("request.yml", b"branch on remote\n");
    peer.git(&["commit", "-am", "Remote branch"]);
    peer.git(&["push", "origin", "main"]);
    let local = fixture.status().await;
    let push = Action::Push {
        remote: "origin".into(),
        destination: "main".into(),
        revision: local.sync_revision.clone(),
    };
    assert_eq!(sync_error(fixture.call(push).await).code, "push-rejected");
    // Config values that would normally use a rebase or a merge do not change Pull.
    fixture.work.git(&["config", "pull.rebase", "true"]);
    fixture.work.git(&["config", "merge.ff", "false"]);
    assert_eq!(
        sync_error(
            fixture
                .call(pull(fixture.status().await.sync_revision))
                .await
        )
        .code,
        "diverged"
    );
    let diverged = fixture.status().await;
    assert_eq!((diverged.ahead, diverged.behind), (1, 1));
    assert_eq!(diverged.head_oid, local.head_oid);
    assert!(!fixture.work.root.join(".git/MERGE_HEAD").exists());
    assert!(diverged.entries.is_empty());
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"local branch\n"
    );

    fixture.work.git(&["switch", "-c", "review/topic"]);
    fixture
        .work
        .write("request.yml", b"uncommitted draft on disk\n");
    let index = fixture.work.index();
    let topic = fixture
        .publish("review/topic", fixture.status().await.sync_revision)
        .await;
    assert_eq!(topic.upstream.as_deref(), Some("origin/review/topic"));
    assert_eq!(fixture.work.index(), index);
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"uncommitted draft on disk\n"
    );
}

#[tokio::test]
async fn sync_push_only_publishes_the_confirmed_upstream_branch() {
    let fixture = SyncFixture::new();
    let published = fixture
        .publish("main", fixture.status().await.sync_revision)
        .await;
    fixture
        .work
        .git(&["config", "branch.main.merge", "refs/heads/team/review"]);
    let status = fixture.status().await;
    let upstream = status.sync.unwrap().upstream.unwrap();
    assert_eq!(
        (upstream.remote.as_str(), upstream.branch.as_str()),
        ("origin", "team/review")
    );
    let refs = || {
        fixture.work.git(&[
            "--git-dir",
            fixture.remote.to_str().unwrap(),
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
        ])
    };
    let push = |destination: &str, revision| Action::Push {
        remote: "origin".into(),
        destination: destination.into(),
        revision,
    };
    assert_eq!(
        sync_error(fixture.call(push("main", published.sync_revision)).await).code,
        "stale-state"
    );
    assert_eq!(
        sync_error(
            fixture
                .call(push("main", status.sync_revision.clone()))
                .await
        )
        .code,
        "stale-state"
    );
    assert_eq!(refs(), b"refs/heads/main\n");
    let (_, changed) = synced(
        fixture
            .call(push("team/review", status.sync_revision))
            .await,
    );
    assert!(!changed);
    assert_eq!(refs(), b"refs/heads/main\nrefs/heads/team/review\n");
}

#[tokio::test]
async fn sync_rejects_missing_remote_unsafe_configuration_and_credentials_in_urls() {
    let fixture = SyncFixture::new();
    let fetch = |revision| Action::Fetch {
        remote: "origin".into(),
        prune: false,
        revision,
    };
    let status = fixture.status().await;
    assert_eq!(
        sync_error(fixture.call(fetch("obsolete".into())).await).code,
        "stale-state"
    );
    assert_eq!(
        sync_error(
            fixture
                .call(Action::Fetch {
                    remote: "--all".into(),
                    prune: false,
                    revision: status.sync_revision
                })
                .await
        )
        .code,
        "remote-config"
    );
    fs::rename(&fixture.remote, fixture.remote.with_extension("missing")).unwrap();
    assert_eq!(
        sync_error(
            fixture
                .call(fetch(fixture.status().await.sync_revision))
                .await
        )
        .code,
        "git-remote"
    );
    for url in [
        "https://user:private-token@example.invalid/repo",
        "ext::printf secret",
        "http://example.invalid/repo",
    ] {
        fixture.work.git(&["remote", "set-url", "origin", url]);
        let error = sync_error(
            fixture
                .call(fetch(fixture.status().await.sync_revision))
                .await,
        );
        assert_eq!(error.code, "remote-config");
        assert!(!error.message.contains("private-token"));
    }
    fixture.work.git(&[
        "remote",
        "set-url",
        "origin",
        "https://example.invalid/repo",
    ]);
    fixture
        .work
        .git(&["config", "credential.helper", "!exit 97"]);
    let status = fixture.status().await;
    assert_eq!(
        status.sync.unwrap().remote_block.unwrap().code,
        "remote-config"
    );
    assert_eq!(
        sync_error(fixture.call(fetch(status.sync_revision)).await).code,
        "remote-config"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sync_cancel_stops_transport_and_preserves_status() {
    let fixture = SyncFixture::new();
    let status = fixture.status().await;
    let executable = wrapper(
        &fixture.work,
        r#"
        for arg in "$@"; do
            if [ "$arg" = fetch ]; then
                ( /bin/sleep 1; printf finished > .git/transport-finished ) &
                printf running > .git/transport-started
                wait
                exit $?
            fi
        done"#,
    );
    let token = CancellationToken::new();
    let cancel = token.clone();
    let marker = fixture.work.root.join(".git/transport-started");
    let (reply, ()) = tokio::join!(
        run(
            &fixture.work.root,
            Action::Fetch {
                remote: "origin".into(),
                prune: false,
                revision: status.sync_revision
            },
            token,
            &executable
        ),
        async {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !marker.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            cancel.cancel();
        }
    );
    let Reply::Sync {
        issue: Some(error),
        status: Some(after),
        worktree_changed: false,
    } = reply.unwrap()
    else {
        panic!("expected cancellation with current status");
    };
    assert_eq!(error.code, "cancelled");
    assert_eq!(after.head_oid, status.head_oid);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(!fixture.work.root.join(".git/transport-finished").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn sync_cancelled_push_reconciles_without_assuming_remote_outcome() {
    for already_published in [false, true] {
        let fixture = SyncFixture::new();
        let initial = fixture
            .publish("main", fixture.status().await.sync_revision)
            .await;
        fixture.work.write("request.yml", b"content to publish\n");
        fixture.work.git(&["commit", "-am", "Advance fixture"]);
        fixture.work.write("request.yml", b"unsaved disk change\n");
        let index = fixture.work.index();
        let status = fixture.status().await;
        let publish = if already_published {
            r#""$real" "$@" || exit $?"#
        } else {
            ":"
        };
        let executable = wrapper(
            &fixture.work,
            &format!(
                r#"
                for arg in "$@"; do
                    if [ "$arg" = push ]; then
                        {publish}
                        printf ready > .git/push-paused
                        exec /bin/sleep 25
                    fi
                done"#
            ),
        );
        let marker = fixture.work.root.join(".git/push-paused");
        let token = CancellationToken::new();
        let cancel = token.clone();
        let (reply, ()) = tokio::join!(
            run(
                &fixture.work.root,
                Action::Push {
                    remote: "origin".into(),
                    destination: "main".into(),
                    revision: status.sync_revision,
                },
                token,
                &executable,
            ),
            async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !marker.exists() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                cancel.cancel();
            }
        );
        let Reply::Sync {
            issue: Some(error),
            status: Some(after),
            worktree_changed: false,
        } = reply.unwrap()
        else {
            panic!("expected an interrupted push with reconciled local status");
        };
        assert_eq!(error.code, "cancelled");
        assert!(
            error
                .message
                .contains("check whether the remote received the commit")
        );
        assert_eq!(after.head_oid, status.head_oid);
        assert_eq!(fixture.work.index(), index);
        assert_eq!(
            fs::read(fixture.work.collection.join("request.yml")).unwrap(),
            b"unsaved disk change\n"
        );
        let remote = fixture.work.git(&[
            "--git-dir",
            fixture.remote.to_str().unwrap(),
            "rev-parse",
            "refs/heads/main",
        ]);
        let expected = if already_published {
            after.head_oid
        } else {
            initial.head_oid
        };
        assert_eq!(remote.trim_ascii(), expected.unwrap().as_bytes());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn sync_pull_rechecks_files_after_fetch_and_sanitizes_auth_failure() {
    let fixture = SyncFixture::new();
    let published = fixture
        .publish("main", fixture.status().await.sync_revision)
        .await;
    let peer = fixture.peer();
    peer.write("request.yml", b"updated remote\n");
    peer.git(&["commit", "-am", "Advance upstream"]);
    peer.git(&["push", "origin", "main"]);
    let executable = wrapper(
        &fixture.work,
        r#"
        for arg in "$@"; do
            if [ "$arg" = fetch ]; then
                "$real" "$@" || exit $?
                printf 'external change\n' > collection/request.yml
                exit 0
            fi
        done"#,
    );
    let reply = run(
        &fixture.work.root,
        Action::Pull {
            revision: published.sync_revision,
        },
        CancellationToken::new(),
        &executable,
    )
    .await;
    assert_eq!(sync_error(reply).code, "dirty-worktree");
    assert_eq!(fixture.status().await.head_oid, published.head_oid);
    assert_eq!(
        fs::read(fixture.work.collection.join("request.yml")).unwrap(),
        b"external change\n"
    );

    let executable = wrapper(
        &fixture.work,
        r#"
        for arg in "$@"; do
            if [ "$arg" = fetch ]; then
                printf 'Authentication failed: private fixture detail\n' >&2
                exit 128
            fi
        done"#,
    );
    let status = fixture.status().await;
    let error = sync_error(
        run(
            &fixture.work.root,
            Action::Fetch {
                remote: "origin".into(),
                prune: false,
                revision: status.sync_revision,
            },
            CancellationToken::new(),
            &executable,
        )
        .await,
    );
    assert_eq!(error.code, "git-auth");
    assert!(!error.message.contains("private fixture detail"));
}
