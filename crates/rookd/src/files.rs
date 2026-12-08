//! One-level directory listings for the desktop's file explorer.
//!
//! Only folders inside a registered project, or inside a Rook worktree of one, may be listed.
//! The path is canonicalized first, so `..` and symlinks that lead out of those roots fail the
//! same way as a path that does not exist. The listing carries names and kinds, never contents.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::worktrees::Entry as Worktree;

/// Most directory entries read from disk.
pub const MAX_SCAN: usize = 2000;
/// Most entries returned.
pub const MAX_ENTRIES: usize = 500;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Dir,
    Link,
    File,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub kind: Kind,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    /// The folder, canonical.
    pub path: String,
    /// Its parent when that is still inside an allowed root.
    pub parent: Option<String>,
    pub entries: Vec<Item>,
    /// More entries exist than were returned.
    pub truncated: bool,
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum FilesError {
    /// Relative, missing, or not inside a project: all the same to the caller.
    #[error("that folder is not inside a project")]
    Outside,
    #[error("that path is not a folder")]
    NotFolder,
    #[error("could not read that folder")]
    Io,
}

/// The Rook worktrees whose repository is inside a registered project.
pub fn worktree_roots(projects: &[PathBuf], worktrees: &[Worktree]) -> Vec<PathBuf> {
    let projects = canonical_all(projects);
    worktrees
        .iter()
        .filter(|w| {
            w.repo
                .canonicalize()
                .is_ok_and(|repo| inside(&repo, &projects))
        })
        .map(|w| w.path.clone())
        .collect()
}

fn canonical_all(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter_map(|p| p.canonicalize().ok()).collect()
}

fn inside(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| path.starts_with(r))
}

/// List `path`, one level deep.
pub fn list(
    path: &Path,
    projects: &[PathBuf],
    worktree_roots: &[PathBuf],
) -> Result<Listing, FilesError> {
    if !path.is_absolute() {
        return Err(FilesError::Outside);
    }
    let roots: Vec<PathBuf> = canonical_all(projects)
        .into_iter()
        .chain(canonical_all(worktree_roots))
        .collect();
    let dir = path.canonicalize().map_err(|_| FilesError::Outside)?;
    if !inside(&dir, &roots) {
        return Err(FilesError::Outside);
    }
    if !dir.is_dir() {
        return Err(FilesError::NotFolder);
    }
    let mut truncated = false;
    let mut items = Vec::new();
    for (i, entry) in std::fs::read_dir(&dir)
        .map_err(|_| FilesError::Io)?
        .enumerate()
    {
        if i >= MAX_SCAN {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let kind = if kind.is_symlink() {
            Kind::Link
        } else if kind.is_dir() {
            Kind::Dir
        } else {
            Kind::File
        };
        items.push(Item { name, kind });
    }
    items.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    if items.len() > MAX_ENTRIES {
        items.truncate(MAX_ENTRIES);
        truncated = true;
    }
    let parent = dir
        .parent()
        .filter(|p| inside(p, &roots))
        .map(|p| p.to_string_lossy().into_owned());
    Ok(Listing {
        path: dir.to_string_lossy().into_owned(),
        parent,
        entries: items,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let api = root.join("api");
        std::fs::create_dir_all(api.join("src")).unwrap();
        std::fs::create_dir_all(api.join("docs")).unwrap();
        std::fs::write(api.join("b.txt"), "x").unwrap();
        std::fs::write(api.join("a.txt"), "x").unwrap();
        (d, api)
    }

    fn names(l: &Listing) -> Vec<(&str, Kind)> {
        l.entries
            .iter()
            .map(|i| (i.name.as_str(), i.kind))
            .collect()
    }

    #[test]
    fn lists_folders_then_files_by_name_and_stops_at_the_project_root() {
        let (_d, api) = tree();
        let l = list(&api, std::slice::from_ref(&api), &[]).unwrap();
        assert_eq!(
            names(&l),
            [
                ("docs", Kind::Dir),
                ("src", Kind::Dir),
                ("a.txt", Kind::File),
                ("b.txt", Kind::File)
            ]
        );
        assert_eq!(l.parent, None);
        assert!(!l.truncated);
        let child = list(&api.join("src"), std::slice::from_ref(&api), &[]).unwrap();
        assert_eq!(child.parent.as_deref(), api.to_str());
    }

    #[test]
    fn nested_projects_step_up_into_the_outer_one() {
        let (_d, api) = tree();
        let projects = [api.clone(), api.join("src")];
        let l = list(&api.join("src"), &projects, &[]).unwrap();
        assert_eq!(l.parent.as_deref(), api.to_str());
    }

    #[test]
    fn anything_outside_the_roots_fails_the_same_way() {
        let (d, api) = tree();
        let projects = std::slice::from_ref(&api);
        let outside = d.path().canonicalize().unwrap();
        std::fs::write(outside.join("file"), "x").unwrap();
        for p in [
            outside.clone(),
            outside.join("file"),
            outside.join("missing"),
            api.join("../.."),
            api.join("src/../.."),
            PathBuf::from("api"),
            PathBuf::new(),
        ] {
            assert_eq!(list(&p, projects, &[]), Err(FilesError::Outside), "{p:?}");
        }
        assert_eq!(list(&api, &[], &[]), Err(FilesError::Outside));
        assert_eq!(
            list(&api.join("a.txt"), projects, &[]),
            Err(FilesError::NotFolder)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_is_listed_as_a_link_and_not_followed() {
        let (d, api) = tree();
        let outside = d.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&outside, api.join("escape")).unwrap();
        let projects = std::slice::from_ref(&api);
        let l = list(&api, projects, &[]).unwrap();
        assert!(names(&l).contains(&("escape", Kind::Link)));
        assert_eq!(
            list(&api.join("escape"), projects, &[]),
            Err(FilesError::Outside)
        );
        // A link that stays inside the project is fine, and shows its real path.
        std::os::unix::fs::symlink(api.join("src"), api.join("inner")).unwrap();
        let l = list(&api.join("inner"), projects, &[]).unwrap();
        assert_eq!(l.path, api.join("src").to_string_lossy());
    }

    #[test]
    fn a_worktree_counts_only_when_its_repo_is_a_project() {
        let (d, api) = tree();
        let root = d.path().canonicalize().unwrap();
        let wt_dir = root.join("home/worktrees/w1");
        std::fs::create_dir_all(wt_dir.join("src")).unwrap();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let entry = |repo: &Path| Worktree {
            id: "w1".into(),
            repo: repo.to_path_buf(),
            path: wt_dir.clone(),
            branch: "rook/w1".into(),
            created_at: 0,
            start: None,
        };
        let projects = std::slice::from_ref(&api);
        assert!(worktree_roots(projects, &[entry(&other)]).is_empty());
        assert!(worktree_roots(&[], &[entry(&api)]).is_empty());
        let roots = worktree_roots(projects, &[entry(&api)]);
        assert_eq!(roots, std::slice::from_ref(&wt_dir));

        let l = list(&wt_dir.join("src"), projects, &roots).unwrap();
        assert_eq!(l.parent.as_deref(), wt_dir.to_str());
        // The worktree root does not step up into the folder that holds the worktrees.
        assert_eq!(list(&wt_dir, projects, &roots).unwrap().parent, None);
        assert_eq!(
            list(&wt_dir, projects, &[]),
            Err(FilesError::Outside),
            "unregistered worktree"
        );
    }

    #[test]
    fn the_listing_is_capped_and_says_so() {
        let (_d, api) = tree();
        let big = api.join("big");
        std::fs::create_dir(&big).unwrap();
        for i in 0..MAX_ENTRIES + 5 {
            std::fs::write(big.join(format!("f{i:04}")), "").unwrap();
        }
        let l = list(&big, std::slice::from_ref(&api), &[]).unwrap();
        assert_eq!(l.entries.len(), MAX_ENTRIES);
        assert!(l.truncated);
        assert_eq!(l.entries[0].name, "f0000");
        let exact = api.join("src");
        for i in 0..MAX_ENTRIES {
            std::fs::write(exact.join(format!("f{i:04}")), "").unwrap();
        }
        let l = list(&exact, std::slice::from_ref(&api), &[]).unwrap();
        assert_eq!(l.entries.len(), MAX_ENTRIES);
        assert!(!l.truncated);
    }
}
