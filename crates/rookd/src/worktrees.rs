//! A git worktree per agent (R8): rookd creates them under its own directory, on a `rook/<id>`
//! branch, so an agent never works in the user's checkout. The user's repository is only touched
//! through `git worktree add|remove` and `git branch -d` (merged branches only).
//!
//! `git` runs with a cleared environment, no user or system config (so no signing prompts or
//! aliases) and hooks disabled, and never through a shell.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    /// The repository's top-level directory.
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub created_at: u64,
    /// The commit the branch started at, so a session's changes include the agent's commits.
    /// Absent in entries made before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    #[serde(flatten)]
    pub entry: Entry,
    /// The directory is still there.
    pub exists: bool,
    /// It has uncommitted or untracked changes.
    pub dirty: bool,
}

/// One open pull request for the directory's current branch. Absent when there is none.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// Read-only git facts for a directory the board is showing. File names stay on disk:
/// the desktop only needs the count.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryStatus {
    /// The path the caller asked about, so the UI can match it to a session cwd.
    pub path: String,
    pub git: bool,
    pub branch: Option<String>,
    pub detached: bool,
    pub changed_files: Option<u32>,
    /// The count stopped at the read cap, so the real number is higher.
    pub changed_files_capped: bool,
    pub pull_request: Option<PullRequest>,
    /// `gh` answered. A missing pull request with this false means the lookup did not run.
    pub pull_request_checked: bool,
    /// The local account this daemon runs as.
    pub user: String,
}

/// What one cleanup pass did, by worktree id.
#[derive(Serialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Sweep {
    pub removed: Vec<String>,
    /// Old enough, but it has uncommitted changes, so it was left for the user to decide.
    pub kept_dirty: Vec<String>,
    /// Old enough, but a session still works in it.
    pub in_use: Vec<String>,
    /// Git refused to remove it; the next pass tries again.
    pub failed: Vec<String>,
}

#[derive(thiserror::Error, Debug)]
pub enum WorktreeError {
    #[error("{0} is not inside a git repository")]
    NotGit(String),
    #[error("invalid base: {0}")]
    BadBase(String),
    #[error("git failed: {0}")]
    Git(String),
    #[error("unknown worktree {0}")]
    Unknown(String),
    #[error("worktree {0} has uncommitted changes; pass force to remove it")]
    Dirty(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct Worktrees {
    dir: PathBuf,
    registry: Mutex<Vec<Entry>>,
    counter: AtomicU64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Run git in `cwd` with a scrubbed environment; returns trimmed stdout.
pub(crate) fn git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let out = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .args(["-c", "core.hooksPath=/dev/null", "-C"])
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| WorktreeError::Git(format!("could not run git: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(WorktreeError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

const STATUS_CAP: usize = 256 * 1024;
const PR_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(800);

fn local_user() -> String {
    let raw = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    raw.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// A branch name safe to pass as one argument to `gh` (no flags, no revision syntax).
fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && !branch.starts_with('-')
        && !branch.contains("//")
        && !branch.ends_with('/')
        && !branch.ends_with(".lock")
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

fn empty_status(path: &Path, user: &str) -> DirectoryStatus {
    DirectoryStatus {
        path: path.display().to_string(),
        git: false,
        branch: None,
        detached: false,
        changed_files: None,
        changed_files_capped: false,
        pull_request: None,
        pull_request_checked: false,
        user: user.to_string(),
    }
}

/// Read at most `cap` bytes of git's stdout, then stop the process.
pub(crate) fn git_capped(
    cwd: &Path,
    args: &[&str],
    cap: usize,
) -> Result<(String, bool), WorktreeError> {
    use std::io::Read;
    let mut child = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .args(["-c", "core.hooksPath=/dev/null", "-C"])
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| WorktreeError::Git(format!("could not run git: {e}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| WorktreeError::Git("git returned no output".into()))?;
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 8192];
    let mut truncated = false;
    loop {
        let n = stdout
            .read(&mut tmp)
            .map_err(|e| WorktreeError::Git(e.to_string()))?;
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > cap {
            let room = cap.saturating_sub(buf.len());
            buf.extend_from_slice(&tmp[..room]);
            truncated = true;
            let _ = child.kill();
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let status = child
        .wait()
        .map_err(|e| WorktreeError::Git(e.to_string()))?;
    if !status.success() && !truncated {
        return Err(WorktreeError::Git(format!(
            "git {} failed",
            args.first().unwrap_or(&"")
        )));
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn https_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 300
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// `gh pr list` for `branch`, read-only, with a short timeout. The user's own `gh` login is used.
/// No answer (missing `gh`, no auth, timeout) is `checked: false`, which is not "no pull request".
fn open_pull_request(repo: &Path, branch: &str) -> (bool, Option<PullRequest>) {
    if !safe_branch(branch) {
        return (false, None);
    }
    let mut child = match Command::new("gh")
        .current_dir(repo)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "open",
            "--json",
            "number,url,title",
            "--limit",
            "1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return (false, None),
    };
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return (false, None);
                }
                break;
            }
            Ok(None) if started.elapsed() > PR_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return (false, None);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(40)),
            Err(_) => return (false, None),
        }
    }
    let mut out = String::new();
    let Some(mut stdout) = child.stdout.take() else {
        return (false, None);
    };
    use std::io::Read;
    if stdout.read_to_string(&mut out).is_err() {
        return (false, None);
    }
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&out) else {
        return (false, None);
    };
    let Some(row) = rows.first() else {
        return (true, None);
    };
    let number = row.get("number").and_then(|n| n.as_u64()).unwrap_or(0);
    let url = row.get("url").and_then(|u| u.as_str()).unwrap_or("");
    let title = row
        .get("title")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim();
    if number == 0 || !https_url(url) || title.is_empty() {
        return (false, None);
    }
    let title = title.chars().take(120).collect();
    (
        true,
        Some(PullRequest {
            number,
            url: url.to_string(),
            title,
        }),
    )
}

/// Git status of one directory. Not a repository, or not an absolute path, is `git: false`.
/// `pull_request` asks `gh` about an open request for the branch; tests leave it off.
pub fn inspect(path: &Path, pull_request: bool) -> DirectoryStatus {
    let user = local_user();
    if !path.is_absolute() {
        return empty_status(path, &user);
    }
    let cwd = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if git(&cwd, &["rev-parse", "--is-inside-work-tree"])
        .ok()
        .as_deref()
        != Some("true")
    {
        return empty_status(path, &user);
    }
    let shown = git(&cwd, &["branch", "--show-current"]).unwrap_or_default();
    let (branch, detached) = if shown.is_empty() {
        (git(&cwd, &["rev-parse", "--short=12", "HEAD"]).ok(), true)
    } else {
        (Some(shown), false)
    };
    let (text, truncated) = git_capped(&cwd, &["status", "--porcelain", "-u"], STATUS_CAP)
        .unwrap_or_else(|_| (String::new(), false));
    let changed = u32::try_from(text.lines().filter(|l| !l.is_empty()).count()).unwrap_or(u32::MAX);
    let mut status = DirectoryStatus {
        path: path.display().to_string(),
        git: true,
        branch,
        detached,
        changed_files: Some(changed),
        changed_files_capped: truncated,
        pull_request: None,
        pull_request_checked: false,
        user,
    };
    if pull_request
        && !detached
        && let Some(branch) = status.branch.clone()
        && let Some(top) = git(&cwd, &["rev-parse", "--show-toplevel"]).ok()
    {
        let (checked, pr) = open_pull_request(Path::new(&top), &branch);
        status.pull_request_checked = checked;
        status.pull_request = pr;
    }
    status
}

/// At most 16 directories. Callers validate the count and that each path is absolute.
pub fn inspect_paths(paths: &[PathBuf]) -> Vec<DirectoryStatus> {
    paths.iter().map(|p| inspect(p, true)).collect()
}

/// A commit-ish that cannot be read as a flag or smuggle revision syntax we did not mean.
fn valid_base(b: &str) -> bool {
    !b.is_empty()
        && b.len() <= 200
        && !b.starts_with('-')
        && !b.contains("..")
        && b.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '@' | '^' | '~')
        })
}

impl Worktrees {
    /// Worktrees live under `dir`; the registry is `dir/registry.json`.
    pub fn open(dir: PathBuf) -> Result<Self, WorktreeError> {
        std::fs::create_dir_all(&dir)?;
        let registry = match std::fs::read(dir.join("registry.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            dir,
            registry: Mutex::new(registry),
            counter: AtomicU64::new(0),
        })
    }

    fn save(&self, entries: &[Entry]) -> Result<(), WorktreeError> {
        let path = self.dir.join("registry.json");
        let tmp = self
            .dir
            .join(format!("registry.json.tmp{}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(entries).unwrap_or_default())?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Create a worktree of `repo` on a new `rook/<id>` branch starting at `base` (default HEAD).
    pub fn create(&self, repo: &Path, base: Option<&str>) -> Result<Entry, WorktreeError> {
        let base = base.unwrap_or("HEAD");
        if !valid_base(base) {
            return Err(WorktreeError::BadBase(base.into()));
        }
        let shown = repo.display().to_string();
        if !repo.is_absolute() {
            return Err(WorktreeError::NotGit(shown));
        }
        let top = git(repo, &["rev-parse", "--show-toplevel"])
            .map_err(|_| WorktreeError::NotGit(shown))?;
        let repo = PathBuf::from(top).canonicalize()?;
        // The commit must exist before anything is created.
        let start = git(
            &repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{base}^{{commit}}"),
            ],
        )
        .map_err(|_| WorktreeError::BadBase(base.into()))?;
        let id = format!(
            "w{:x}{:04x}",
            now_ms(),
            self.counter.fetch_add(1, Ordering::Relaxed) & 0xffff
        );
        let path = self.dir.join(&id);
        let branch = format!("rook/{id}");
        let path_s = path.to_string_lossy().into_owned();
        git(&repo, &["worktree", "add", "-b", &branch, &path_s, base])?;
        let entry = Entry {
            id,
            repo,
            path: path.canonicalize()?,
            branch,
            created_at: now_ms(),
            start: Some(start),
        };
        let mut reg = self.lock();
        reg.push(entry.clone());
        self.save(&reg)?;
        Ok(entry)
    }

    /// The repository a worktree rookd made belongs to, if `path` is inside one (registry only:
    /// no git, no disk).
    pub fn repo_of(&self, path: &Path) -> Option<PathBuf> {
        self.lock()
            .iter()
            .find(|e| path.starts_with(&e.path))
            .map(|e| e.repo.clone())
    }

    /// The commit the Rook worktree holding `path` started at, when it was recorded.
    pub fn start_of(&self, path: &Path) -> Option<String> {
        self.lock()
            .iter()
            .find(|e| path.starts_with(&e.path))
            .and_then(|e| e.start.clone())
    }

    /// The registry as it is, without touching git or the disk.
    pub fn entries(&self) -> Vec<Entry> {
        self.lock().clone()
    }

    pub fn list(&self) -> Vec<Info> {
        let entries = self.lock().clone();
        entries
            .into_iter()
            .map(|entry| {
                let exists = entry.path.is_dir();
                let dirty = exists
                    && git(&entry.path, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty());
                Info {
                    entry,
                    exists,
                    dirty,
                }
            })
            .collect()
    }

    /// Remove every worktree created more than `max_age` ago, except those a session in `busy`
    /// works in and those with uncommitted changes (never forced: a timer must not throw work
    /// away). Branches go only when merged, as in [`Self::remove`].
    pub fn sweep(&self, max_age: std::time::Duration, busy: &[PathBuf]) -> Sweep {
        let cutoff =
            now_ms().saturating_sub(u64::try_from(max_age.as_millis()).unwrap_or(u64::MAX));
        let old: Vec<Entry> = self
            .lock()
            .iter()
            .filter(|e| e.created_at <= cutoff)
            .cloned()
            .collect();
        let mut report = Sweep::default();
        for entry in old {
            if busy.iter().any(|b| b.starts_with(&entry.path)) {
                report.in_use.push(entry.id);
                continue;
            }
            match self.remove(&entry.id, false) {
                Ok(()) => report.removed.push(entry.id),
                Err(WorktreeError::Dirty(_)) => report.kept_dirty.push(entry.id),
                // Removed by someone else between the read and now.
                Err(WorktreeError::Unknown(_)) => {}
                Err(_) => report.failed.push(entry.id),
            }
        }
        report
    }

    /// Remove a worktree. Uncommitted changes need `force`. Its branch is deleted only when it
    /// is fully merged (`git branch -d`), so unmerged work is never lost silently.
    pub fn remove(&self, id: &str, force: bool) -> Result<(), WorktreeError> {
        let entry = self
            .lock()
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| WorktreeError::Unknown(id.into()))?;
        if entry.path.is_dir() {
            let dirty = git(&entry.path, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty());
            if dirty && !force {
                return Err(WorktreeError::Dirty(id.into()));
            }
            let path = entry.path.to_string_lossy().into_owned();
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(&path);
            git(&entry.repo, &args)?;
        } else {
            git(&entry.repo, &["worktree", "prune"])?;
        }
        let _ = git(&entry.repo, &["branch", "-d", &entry.branch]);
        let mut reg = self.lock();
        reg.retain(|e| e.id != id);
        self.save(&reg)?;
        Ok(())
    }
}
