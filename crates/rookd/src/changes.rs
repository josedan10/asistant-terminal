//! What a session changed: a read-only unified diff of its folder, for the desktop's Changes tab.
//!
//! A Rook worktree is compared with the commit it started at, so the agent's own commits show
//! too. Any other folder is compared with `HEAD` (uncommitted work only). Untracked files show as
//! added. Git runs through the worktree runner (cleared environment, no user or system config, no
//! hooks, never a shell), and external diff and textconv drivers are off. Untracked files are read
//! only when they are regular files inside the repository (symlinks are never followed), and the
//! whole patch stops at [`PATCH_CAP`] bytes.

use std::path::{Component, Path};

use serde::Serialize;

use crate::worktrees::{git, git_capped};

/// The most patch text one answer carries.
pub const PATCH_CAP: usize = 1024 * 1024;
/// Untracked files larger than this are listed as skipped instead of read.
const UNTRACKED_FILE_MAX: u64 = 256 * 1024;
const UNTRACKED_LIST_CAP: usize = 256 * 1024;
/// Git's empty tree, for a repository with no commit yet.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// What the patch is compared with.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Against {
    /// The commit the Rook worktree started at.
    Start,
    /// The folder's current commit: uncommitted work only.
    Head,
    /// The repository has no commit yet.
    Empty,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// The folder is inside a git repository. Without one there is nothing to compare.
    pub git: bool,
    pub against: Against,
    /// The commit compared with (12 characters), absent for an empty repository.
    pub base: Option<String>,
    /// `git diff` output, then one "new file" patch per untracked file.
    pub patch: String,
    /// The patch stopped at the cap.
    pub truncated: bool,
    /// Untracked files left out: too large, or a name that cannot be shown safely.
    pub untracked_skipped: u32,
}

fn none(git: bool) -> Changes {
    Changes {
        git,
        against: Against::Head,
        base: None,
        patch: String::new(),
        truncated: false,
        untracked_skipped: 0,
    }
}

/// A full commit id: nothing else is passed to git as the base.
fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A repository-relative path git listed that is safe to read and to show on one patch line.
fn readable_name(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.chars().any(char::is_control)
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// A "new file" patch for an untracked file, in `git diff` form.
fn added_patch(rel: &str, bytes: &[u8]) -> String {
    let mut out = format!("diff --git a/{rel} b/{rel}\nnew file mode 100644\n");
    let Ok(text) = std::str::from_utf8(bytes) else {
        out.push_str(&format!("Binary files /dev/null and b/{rel} differ\n"));
        return out;
    };
    if text.contains('\0') {
        out.push_str(&format!("Binary files /dev/null and b/{rel} differ\n"));
        return out;
    }
    if text.is_empty() {
        return out;
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    out.push_str(&format!(
        "--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    ));
    for line in &lines {
        out.push('+');
        out.push_str(line);
    }
    if !text.ends_with('\n') {
        out.push_str("\n\\ No newline at end of file\n");
    }
    out
}

/// The changes in `dir`, compared with `start` when it is a commit of that repository (a Rook
/// worktree's start), else with `HEAD`.
pub fn changes(dir: &Path, start: Option<&str>) -> Changes {
    if !dir.is_absolute()
        || git(dir, &["rev-parse", "--is-inside-work-tree"])
            .ok()
            .as_deref()
            != Some("true")
    {
        return none(false);
    }
    let Ok(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return none(false);
    };
    let top = Path::new(&top);

    let commit = |rev: &str| {
        git(
            dir,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{rev}^{{commit}}"),
            ],
        )
        .ok()
    };
    let (against, base) = match start.filter(|s| is_commit_id(s)).and_then(commit) {
        Some(sha) => (Against::Start, Some(sha)),
        None => match commit("HEAD") {
            Some(sha) => (Against::Head, Some(sha)),
            None => (Against::Empty, None),
        },
    };
    let rev = base.clone().unwrap_or_else(|| EMPTY_TREE.to_string());

    let (mut patch, mut truncated) = git_capped(
        top,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &rev,
            "--",
        ],
        PATCH_CAP,
    )
    .unwrap_or_default();

    let mut skipped = 0_u32;
    if !truncated {
        let (list, list_cut) = git_capped(
            top,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            UNTRACKED_LIST_CAP,
        )
        .unwrap_or_default();
        let mut names: Vec<&str> = list.split('\0').filter(|n| !n.is_empty()).collect();
        if list_cut {
            // The last name may be cut short.
            names.pop();
            skipped = skipped.saturating_add(1);
        }
        for rel in names {
            if !readable_name(rel) {
                skipped = skipped.saturating_add(1);
                continue;
            }
            let path = top.join(rel);
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() || meta.len() > UNTRACKED_FILE_MAX {
                skipped = skipped.saturating_add(1);
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                skipped = skipped.saturating_add(1);
                continue;
            };
            let one = added_patch(rel, &bytes);
            if patch.len().saturating_add(one.len()) > PATCH_CAP {
                truncated = true;
                break;
            }
            patch.push_str(&one);
        }
    }

    Changes {
        git: true,
        against,
        base: base.map(|b| b.chars().take(12).collect()),
        patch,
        truncated,
        untracked_skipped: skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_commit_ids_are_used_as_the_base() {
        assert!(is_commit_id(&"a".repeat(40)));
        assert!(is_commit_id(&"0".repeat(64)));
        for bad in ["HEAD", "main", "--output=x", "abc", &"g".repeat(40)] {
            assert!(!is_commit_id(bad), "{bad}");
        }
    }

    #[test]
    fn names_that_escape_or_break_lines_are_not_read() {
        assert!(readable_name("src/main.rs"));
        for bad in [
            "",
            "../x",
            "/etc/passwd",
            "a/../../b",
            "new\nline",
            "tab\there",
        ] {
            assert!(!readable_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn an_added_file_reads_like_git_diff() {
        assert_eq!(
            added_patch("n.txt", b"one\ntwo\n"),
            "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"
        );
        assert!(added_patch("n.txt", b"x").ends_with("+x\n\\ No newline at end of file\n"));
        assert!(
            added_patch("b.bin", b"\0\x01").contains("Binary files /dev/null and b/b.bin differ")
        );
        assert!(added_patch("b.bin", &[0xff, 0xfe]).contains("Binary files"));
        assert_eq!(
            added_patch("e.txt", b""),
            "diff --git a/e.txt b/e.txt\nnew file mode 100644\n"
        );
    }
}
