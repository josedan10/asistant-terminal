//! Choose a project folder with the system's own folder picker.
//!
//! The picker runs from this command only: the window gets no dialog permissions, so it cannot
//! open a picker (or read what one returns) any other way.

use std::path::{Path, PathBuf};

/// Where the picker opens: the folder typed so far if it exists, else its nearest existing
/// parent, else the home folder. A relative or empty path is not a place to start.
pub fn start_dir(typed: Option<&str>, home: Option<PathBuf>) -> Option<PathBuf> {
    let typed = typed.map(str::trim).filter(|t| !t.is_empty());
    let from_typed = typed
        .map(|t| expand_home(t, home.as_deref()))
        .filter(|p| p.is_absolute())
        .and_then(|p| p.ancestors().find(|a| a.is_dir()).map(Path::to_path_buf));
    from_typed.or(home.filter(|h| h.is_dir()))
}

/// `~` and `~/x` mean the home folder, as a person types them.
fn expand_home(typed: &str, home: Option<&Path>) -> PathBuf {
    match (typed, home) {
        ("~", Some(h)) => h.to_path_buf(),
        (t, Some(h)) if t.starts_with("~/") => h.join(&t[2..]),
        (t, _) => PathBuf::from(t),
    }
}

/// The person's home folder.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_opens_where_the_typed_folder_is() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let home = Some(tmp.path().to_path_buf());
        let typed = project.to_str().unwrap();
        assert_eq!(start_dir(Some(typed), home.clone()), Some(project.clone()));
        // A folder that does not exist yet: its nearest existing parent.
        let missing = project.join("not/yet");
        assert_eq!(
            start_dir(missing.to_str(), home.clone()),
            Some(project.clone())
        );
        assert_eq!(start_dir(Some("~/project"), home.clone()), Some(project));
    }

    #[test]
    fn without_a_usable_folder_the_picker_opens_at_home() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Some(tmp.path().to_path_buf());
        for typed in [None, Some(""), Some("  "), Some("relative/dir")] {
            assert_eq!(start_dir(typed, home.clone()), home, "{typed:?}");
        }
        assert_eq!(start_dir(None, None), None);
        assert_eq!(start_dir(None, Some(tmp.path().join("gone"))), None);
    }
}
