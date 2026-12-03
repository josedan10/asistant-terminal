//! The project registry: which folders on this computer may be shown to remote viewers.
//!
//! A project is a short name (`api`) and a folder. With nothing registered, sync shares every
//! session, as it always did. Once at least one folder is registered, only sessions working inside
//! a registered folder are shared (a session in a git worktree rookd made counts as its
//! repository), and each shared card carries the project's name instead of any path. The folder
//! itself never leaves the computer.
//!
//! This is a visibility control for the owner's own remote viewers; it is not a boundary against
//! the owner (the kill switch always works). The file is `projects.json` (mode 0600), written
//! atomically.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use rook_protocol::valid_id;
use serde::{Deserialize, Serialize};

/// Most projects that can be registered.
pub const MAX_PROJECTS: usize = 50;
/// Longest project name.
pub const MAX_NAME_LEN: usize = 32;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    /// The name viewers see.
    pub id: String,
    /// The folder on this computer (absolute, resolved).
    pub path: PathBuf,
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum ProjectError {
    #[error("a project name is 1 to 32 letters, digits, '-', '_' or '.'")]
    BadName,
    #[error("that folder does not exist or is not a folder")]
    BadPath,
    #[error("a project named {0} already exists")]
    DuplicateName(String),
    #[error("that folder is already a project ({0})")]
    DuplicatePath(String),
    #[error("too many projects (at most {MAX_PROJECTS})")]
    TooMany,
    #[error("no project named {0}")]
    Unknown(String),
    #[error("project file: {0}")]
    File(String),
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_NAME_LEN
        && valid_id(n)
        && !n.contains(':')
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub struct Projects {
    file: Option<PathBuf>,
    list: Mutex<Vec<Project>>,
    generation: AtomicU64,
}

impl Projects {
    /// Nothing registered and nothing saved (tests, and daemons without a home).
    pub fn in_memory() -> Self {
        Self {
            file: None,
            list: Mutex::default(),
            generation: AtomicU64::new(0),
        }
    }

    /// Load `file` (a missing file is an empty registry). An unreadable or invalid file is an
    /// error, never silently "share everything".
    pub fn open(file: PathBuf) -> Result<Self, ProjectError> {
        let list = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<Vec<Project>>(&bytes)
                .map_err(|e| ProjectError::File(e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(ProjectError::File(e.kind().to_string())),
        };
        if list.len() > MAX_PROJECTS || list.iter().any(|p| !valid_name(&p.id)) {
            return Err(ProjectError::File("invalid contents".into()));
        }
        Ok(Self {
            file: Some(file),
            list: Mutex::new(list),
            generation: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Project>> {
        self.list.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes whenever the registry does; the sync client resends its board when it moves.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn list(&self) -> Vec<Project> {
        self.lock().clone()
    }

    pub fn add(&self, name: &str, path: &Path) -> Result<Project, ProjectError> {
        if !valid_name(name) {
            return Err(ProjectError::BadName);
        }
        let path = path.canonicalize().map_err(|_| ProjectError::BadPath)?;
        if !path.is_dir() {
            return Err(ProjectError::BadPath);
        }
        let mut list = self.lock();
        if list.len() >= MAX_PROJECTS {
            return Err(ProjectError::TooMany);
        }
        if list.iter().any(|p| p.id == name) {
            return Err(ProjectError::DuplicateName(name.into()));
        }
        if let Some(p) = list.iter().find(|p| p.path == path) {
            return Err(ProjectError::DuplicatePath(p.id.clone()));
        }
        let project = Project {
            id: name.into(),
            path,
        };
        let mut next = list.clone();
        next.push(project.clone());
        self.save(&next)?;
        *list = next;
        self.generation.fetch_add(1, Ordering::Release);
        Ok(project)
    }

    pub fn remove(&self, name: &str) -> Result<(), ProjectError> {
        let mut list = self.lock();
        if !list.iter().any(|p| p.id == name) {
            return Err(ProjectError::Unknown(name.into()));
        }
        let next: Vec<Project> = list.iter().filter(|p| p.id != name).cloned().collect();
        self.save(&next)?;
        *list = next;
        self.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// The project a folder belongs to: the registered folder that contains it, the deepest one
    /// when they nest.
    pub fn lookup(&self, dir: &Path) -> Option<String> {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        self.lock()
            .iter()
            .filter(|p| dir.starts_with(&p.path))
            .max_by_key(|p| p.path.components().count())
            .map(|p| p.id.clone())
    }

    /// Whether anything is registered (and so sessions outside every project are hidden).
    pub fn restricts(&self) -> bool {
        !self.lock().is_empty()
    }

    fn save(&self, list: &[Project]) -> Result<(), ProjectError> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let err = |e: std::io::Error| ProjectError::File(e.kind().to_string());
        let json =
            serde_json::to_vec_pretty(list).map_err(|e| ProjectError::File(e.to_string()))?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".tmp{}", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let written = opts.open(&tmp).and_then(|mut f| {
            f.write_all(&json)?;
            f.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err(e));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let api = root.join("api");
        let web = root.join("web");
        std::fs::create_dir_all(api.join("src/deep")).unwrap();
        std::fs::create_dir_all(&web).unwrap();
        (d, api, web)
    }

    #[test]
    fn empty_means_no_restriction() {
        let p = Projects::in_memory();
        assert!(!p.restricts());
        assert_eq!(p.lookup(Path::new("/anywhere")), None);
    }

    #[test]
    fn a_folder_and_everything_inside_it_belongs_to_the_project() {
        let (_d, api, web) = dirs();
        let p = Projects::in_memory();
        p.add("api", &api).unwrap();
        assert!(p.restricts());
        assert_eq!(p.lookup(&api).as_deref(), Some("api"));
        assert_eq!(p.lookup(&api.join("src/deep")).as_deref(), Some("api"));
        assert_eq!(p.lookup(&web), None);
        // A sibling that merely shares a name prefix is not inside it.
        let apix = api.parent().unwrap().join("api-other");
        std::fs::create_dir_all(&apix).unwrap();
        assert_eq!(p.lookup(&apix), None);
    }

    #[test]
    fn nested_projects_pick_the_deepest() {
        let (_d, api, _web) = dirs();
        let p = Projects::in_memory();
        p.add("outer", &api).unwrap();
        p.add("inner", &api.join("src")).unwrap();
        assert_eq!(p.lookup(&api.join("src/deep")).as_deref(), Some("inner"));
        assert_eq!(p.lookup(&api).as_deref(), Some("outer"));
    }

    #[test]
    fn bad_input_is_refused() {
        let (d, api, _web) = dirs();
        let p = Projects::in_memory();
        for bad in ["", "has space", "a/b", "x:y", "é", &"a".repeat(33), "-.-\n"] {
            assert_eq!(p.add(bad, &api), Err(ProjectError::BadName), "{bad:?}");
        }
        assert_eq!(
            p.add("ok", &d.path().join("missing")),
            Err(ProjectError::BadPath)
        );
        let file = d.path().join("a-file");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(p.add("ok", &file), Err(ProjectError::BadPath));
        p.add("api", &api).unwrap();
        assert_eq!(
            p.add("api", &d.path().join("web")),
            Err(ProjectError::DuplicateName("api".into()))
        );
        assert_eq!(
            p.add("again", &api),
            Err(ProjectError::DuplicatePath("api".into()))
        );
        assert_eq!(p.list().len(), 1);
    }

    #[test]
    fn there_is_a_cap() {
        let d = tempfile::tempdir().unwrap();
        let p = Projects::in_memory();
        for i in 0..MAX_PROJECTS {
            let dir = d.path().join(format!("d{i}"));
            std::fs::create_dir(&dir).unwrap();
            p.add(&format!("p{i}"), &dir).unwrap();
        }
        let extra = d.path().join("extra");
        std::fs::create_dir(&extra).unwrap();
        assert_eq!(p.add("extra", &extra), Err(ProjectError::TooMany));
    }

    #[test]
    fn it_survives_a_restart_and_a_remove_forgets() {
        let (d, api, web) = dirs();
        let file = d.path().join("projects.json");
        let p = Projects::open(file.clone()).unwrap();
        p.add("api", &api).unwrap();
        p.add("web", &web).unwrap();
        let g = p.generation();
        let again = Projects::open(file.clone()).unwrap();
        assert_eq!(again.list(), p.list());
        p.remove("api").unwrap();
        assert!(p.generation() > g);
        assert_eq!(Projects::open(file).unwrap().list().len(), 1);
        assert_eq!(p.remove("api"), Err(ProjectError::Unknown("api".into())));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (d, api, _web) = dirs();
        let file = d.path().join("projects.json");
        Projects::open(file.clone())
            .unwrap()
            .add("api", &api)
            .unwrap();
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_damaged_file_is_an_error_not_share_everything() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("projects.json");
        std::fs::write(&file, "not json").unwrap();
        assert!(matches!(
            Projects::open(file.clone()),
            Err(ProjectError::File(_))
        ));
        std::fs::write(&file, r#"[{"id":"bad name","path":"/x"}]"#).unwrap();
        assert!(matches!(Projects::open(file), Err(ProjectError::File(_))));
    }
}
