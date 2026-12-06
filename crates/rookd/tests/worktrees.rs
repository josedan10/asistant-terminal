//! Worktrees (4C R8) against a real git repository in a temp dir. Git runs with no user config
//! so a developer's signing setup can't interfere.

use std::path::{Path, PathBuf};
use std::process::Command;

use rookd::worktrees::{WorktreeError, Worktrees, inspect};

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Env {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    wt: Worktrees,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let wt = Worktrees::open(root.join("worktrees")).unwrap();
    Env {
        _dir: dir,
        repo,
        wt,
    }
}

#[test]
fn creates_a_worktree_on_a_new_branch_without_touching_the_checkout() {
    let e = env();
    let before = git(&e.repo, &["status", "--porcelain"]);
    let entry = e.wt.create(&e.repo, None).unwrap();
    assert!(entry.path.join("a.txt").is_file(), "files are checked out");
    assert_eq!(entry.branch, format!("rook/{}", entry.id));
    assert_eq!(
        git(&entry.path, &["branch", "--show-current"]),
        entry.branch
    );
    assert!(
        entry.path.starts_with(
            e.repo
                .parent()
                .unwrap()
                .join("worktrees")
                .canonicalize()
                .unwrap()
        )
    );
    assert_eq!(git(&e.repo, &["status", "--porcelain"]), before);
    assert_eq!(git(&e.repo, &["branch", "--show-current"]), "main");
}

#[test]
fn a_subdirectory_resolves_to_the_repository_and_base_can_be_a_branch() {
    let e = env();
    std::fs::create_dir(e.repo.join("sub")).unwrap();
    git(&e.repo, &["branch", "feature"]);
    let entry = e.wt.create(&e.repo.join("sub"), Some("feature")).unwrap();
    assert_eq!(entry.repo, e.repo);
}

#[test]
fn rejects_non_repos_relative_paths_and_bad_bases() {
    let e = env();
    let plain = tempfile::tempdir().unwrap();
    assert!(matches!(
        e.wt.create(plain.path(), None),
        Err(WorktreeError::NotGit(_))
    ));
    assert!(matches!(
        e.wt.create(Path::new("relative"), None),
        Err(WorktreeError::NotGit(_))
    ));
    for bad in ["--upload-pack=x", "-b", "a..b", "", "has space", "x;y"] {
        assert!(
            matches!(
                e.wt.create(&e.repo, Some(bad)),
                Err(WorktreeError::BadBase(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        e.wt.create(&e.repo, Some("no-such-branch")),
        Err(WorktreeError::BadBase(_))
    ));
    assert!(e.wt.list().is_empty(), "nothing was created");
}

#[test]
fn directory_status_reports_the_branch_and_how_many_files_changed() {
    let e = env();
    let clean = inspect(&e.repo, false);
    assert!(clean.git);
    assert_eq!(clean.branch.as_deref(), Some("main"));
    assert!(!clean.detached);
    assert_eq!(clean.changed_files, Some(0));
    assert!(!clean.pull_request_checked);
    std::fs::write(e.repo.join("new.txt"), "two\n").unwrap();
    std::fs::write(e.repo.join("a.txt"), "changed\n").unwrap();
    let dirty = inspect(&e.repo, false);
    assert_eq!(dirty.changed_files, Some(2));

    let plain = tempfile::tempdir().unwrap();
    assert!(!inspect(plain.path(), false).git);
    assert!(!inspect(Path::new("relative"), false).git);
}

#[test]
fn lists_with_dirty_and_survives_a_reopen() {
    let e = env();
    let entry = e.wt.create(&e.repo, None).unwrap();
    assert!(!e.wt.list()[0].dirty);
    std::fs::write(entry.path.join("new.txt"), "x").unwrap();
    let info = &e.wt.list()[0];
    assert!(info.exists && info.dirty);
    let reopened = Worktrees::open(entry.path.parent().unwrap().to_path_buf()).unwrap();
    assert_eq!(reopened.list()[0].entry, entry);
}

#[test]
fn a_dirty_worktree_needs_force_and_a_clean_one_is_removed_with_its_merged_branch() {
    let e = env();
    let entry = e.wt.create(&e.repo, None).unwrap();
    std::fs::write(entry.path.join("new.txt"), "x").unwrap();
    assert!(matches!(
        e.wt.remove(&entry.id, false),
        Err(WorktreeError::Dirty(_))
    ));
    assert!(entry.path.is_dir());
    e.wt.remove(&entry.id, true).unwrap();
    assert!(!entry.path.exists());
    assert!(e.wt.list().is_empty());
    // The branch had no commits of its own, so it is merged and gone.
    assert_eq!(git(&e.repo, &["branch", "--list", &entry.branch]), "");
}

#[test]
fn an_unmerged_branch_survives_removal() {
    let e = env();
    let entry = e.wt.create(&e.repo, None).unwrap();
    std::fs::write(entry.path.join("work.txt"), "agent work").unwrap();
    git(&entry.path, &["add", "."]);
    git(&entry.path, &["commit", "-q", "-m", "agent"]);
    e.wt.remove(&entry.id, false).unwrap();
    assert!(!entry.path.exists());
    assert!(git(&e.repo, &["branch", "--list", &entry.branch]).contains(&entry.branch));
}

#[test]
fn removing_unknown_or_vanished_worktrees() {
    let e = env();
    assert!(matches!(
        e.wt.remove("nope", false),
        Err(WorktreeError::Unknown(_))
    ));
    let entry = e.wt.create(&e.repo, None).unwrap();
    std::fs::remove_dir_all(&entry.path).unwrap();
    assert!(!e.wt.list()[0].exists);
    e.wt.remove(&entry.id, false).unwrap();
    assert!(e.wt.list().is_empty());
}

#[test]
fn a_worktree_and_anything_inside_it_resolves_to_its_repository() {
    let e = env();
    let entry = e.wt.create(&e.repo, None).unwrap();
    std::fs::create_dir(entry.path.join("deep")).unwrap();
    assert_eq!(e.wt.repo_of(&entry.path), Some(e.repo.clone()));
    assert_eq!(e.wt.repo_of(&entry.path.join("deep")), Some(e.repo.clone()));
    assert_eq!(
        e.wt.repo_of(&e.repo),
        None,
        "the checkout itself is not a worktree"
    );
    assert_eq!(e.wt.repo_of(Path::new("/somewhere/else")), None);
}
