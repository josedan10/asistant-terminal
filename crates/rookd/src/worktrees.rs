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
fn git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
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
        git(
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
