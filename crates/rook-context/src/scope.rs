//! The shared ignore list (R10): which files of a project an agent's code-nav tools may see.
//!
//! A file is out of scope when any of these hide it:
//! - `.gitignore`, `.ignore` and `.rookignore` files from the scope root down to the file (also
//!   outside a git repository; a later file in that list wins within one directory, and a deeper
//!   directory wins over a shallower one). Ignore files above the root are not read.
//! - `.git/` itself.
//! - Built-in secret defaults ([`SECRET_GLOBS`]), whatever the ignore files say. Templates such as
//!   `.env.example` stay visible.
//!
//! Other dotfiles (`.github/`, `.nvmrc`) are in scope.

use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, WalkBuilder};

/// Ignore files read in every directory, lowest precedence first.
pub const IGNORE_FILES: &[&str] = &[".gitignore", ".ignore", ".rookignore"];

/// Files that hold credentials. Matched against the path relative to the scope root, at any depth.
pub const SECRET_GLOBS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "*.kdbx",
    "*.tfstate",
    "*.tfstate.*",
    "id_rsa*",
    "id_dsa*",
    "id_ecdsa*",
    "id_ed25519*",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
    "credentials",
    "credentials.json",
    "secrets.json",
    "secrets.yaml",
    "secrets.yml",
    ".ssh",
    ".aws",
    ".gnupg",
];

/// Secret-looking names that are templates, not secrets.
pub const SECRET_EXCEPTIONS: &[&str] =
    &[".env.example", ".env.sample", ".env.template", ".env.dist"];

#[derive(thiserror::Error, Debug)]
pub enum ScopeError {
    #[error("scope root {path}: {source}")]
    Root {
        path: String,
        source: std::io::Error,
    },
    #[error("scope root {0} is not a directory")]
    NotDir(String),
}

/// The files of one project root that code-nav tools may list and read.
pub struct Scope {
    root: PathBuf,
    secrets: GlobSet,
    exceptions: GlobSet,
}

fn any_depth(globs: &[&str]) -> GlobSet {
    let mut b = GlobSetBuilder::new();
    for g in globs {
        // `**/x` matches `x` at the root and in any directory; `x/**` covers secret directories.
        for pattern in [format!("**/{g}"), format!("**/{g}/**")] {
            b.add(Glob::new(&pattern).expect("built-in glob is valid"));
        }
    }
    b.build().expect("built-in globs are valid")
}

impl Scope {
    /// A scope rooted at `root` (canonicalized, so later checks compare real paths).
    pub fn new(root: &Path) -> Result<Self, ScopeError> {
        let root = root.canonicalize().map_err(|source| ScopeError::Root {
            path: root.display().to_string(),
            source,
        })?;
        if !root.is_dir() {
            return Err(ScopeError::NotDir(root.display().to_string()));
        }
        Ok(Self {
            root,
            secrets: any_depth(SECRET_GLOBS),
            exceptions: any_depth(SECRET_EXCEPTIONS),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `path` relative to the root, if it is inside it.
    pub fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.root).ok()
    }

    /// The in-scope file or directory an agent named, relative to the root or absolute. Missing
    /// and out-of-scope paths (including symlinks that lead out) give the same error.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, crate::ToolError> {
        let not_found = || crate::ToolError::NotFound(path.into());
        let real = self
            .root
            .join(path)
            .canonicalize()
            .map_err(|_| not_found())?;
        if self.allows(&real) {
            Ok(real)
        } else {
            Err(not_found())
        }
    }

    /// Whether a root-relative path names a secret (or something inside a secret directory).
    pub fn is_secret(&self, rel: &Path) -> bool {
        self.secrets.is_match(rel) && !self.exceptions.is_match(rel)
    }

    fn is_git_dir(rel: &Path) -> bool {
        rel.components().any(|c| c.as_os_str() == ".git")
    }

    /// Whether `path` (absolute, already canonical) may be seen. Paths outside the root never may.
    pub fn allows(&self, path: &Path) -> bool {
        let Some(rel) = self.relative(path) else {
            return false;
        };
        if rel.as_os_str().is_empty() {
            return true;
        }
        if Self::is_git_dir(rel) || self.is_secret(rel) {
            return false;
        }
        let is_dir = path.is_dir();
        // Directories from the file's parent up to the root; the deepest decision wins.
        let dirs = path
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(&self.root));
        for dir in dirs {
            let gi = matcher(dir);
            let m = gi.matched_path_or_any_parents(path, is_dir);
            if m.is_ignore() {
                return false;
            }
            if m.is_whitelist() {
                return true;
            }
        }
        true
    }

    /// Every file in scope under `under` (the root when `None`), in path order.
    pub fn files(&self, under: Option<&Path>) -> Vec<PathBuf> {
        let start = under.unwrap_or(&self.root);
        if !self.allows(start) {
            return Vec::new();
        }
        let root = self.root.clone();
        let secrets = self.secrets.clone();
        let exceptions = self.exceptions.clone();
        let keep = move |e: &DirEntry| {
            let Ok(rel) = e.path().strip_prefix(&root) else {
                return false;
            };
            !Scope::is_git_dir(rel) && !(secrets.is_match(rel) && !exceptions.is_match(rel))
        };
        let mut walk = WalkBuilder::new(start);
        walk.hidden(false)
            .parents(false)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(false)
            .ignore(true)
            .require_git(false)
            .follow_links(false)
            .sort_by_file_name(|a, b| a.cmp(b))
            .filter_entry(keep);
        for name in &IGNORE_FILES[2..] {
            walk.add_custom_ignore_filename(name);
        }
        let files: Vec<PathBuf> = walk
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(DirEntry::into_path)
            .collect();
        // A walk below the root does not see ignore files above `start`; check those paths fully.
        if start == self.root {
            files
        } else {
            files.into_iter().filter(|p| self.allows(p)).collect()
        }
    }
}

/// The ignore rules one directory's own ignore files define.
fn matcher(dir: &Path) -> Gitignore {
    let mut b = GitignoreBuilder::new(dir);
    for name in IGNORE_FILES {
        let file = dir.join(name);
        if file.is_file() {
            // A malformed line only drops that line; the rest of the file still applies.
            let _ = b.add(file);
        }
    }
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, body) in files {
            let p = dir.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        dir
    }

    fn listed(scope: &Scope) -> Vec<String> {
        scope
            .files(None)
            .iter()
            .map(|p| scope.relative(p).unwrap().display().to_string())
            .collect()
    }

    #[test]
    fn gitignore_and_rookignore_hide_files_and_directories() {
        let dir = tree(&[
            (".gitignore", "target/\n*.log\n"),
            (".rookignore", "fixtures/big/\n"),
            ("src/main.rs", "fn main() {}"),
            ("target/debug/out.rs", "x"),
            ("app.log", "x"),
            ("fixtures/big/blob.json", "{}"),
            ("fixtures/small.json", "{}"),
        ]);
        let scope = Scope::new(dir.path()).unwrap();
        assert_eq!(
            listed(&scope),
            [
                ".gitignore",
                ".rookignore",
                "fixtures/small.json",
                "src/main.rs"
            ]
        );
        let root = scope.root().to_path_buf();
        assert!(!scope.allows(&root.join("target/debug/out.rs")));
        assert!(!scope.allows(&root.join("app.log")));
        assert!(!scope.allows(&root.join("fixtures/big/blob.json")));
        assert!(scope.allows(&root.join("src/main.rs")));
    }

    #[test]
    fn nested_ignore_files_apply_below_their_directory_and_can_reinclude() {
        let dir = tree(&[
            (".gitignore", "*.gen.ts\n"),
            ("web/.gitignore", "dist/\n!keep.gen.ts\n"),
            ("web/dist/app.js", "x"),
            ("web/keep.gen.ts", "x"),
            ("web/other.gen.ts", "x"),
            ("api/dist/app.js", "x"),
        ]);
        let scope = Scope::new(dir.path()).unwrap();
        let root = scope.root().to_path_buf();
        assert!(!scope.allows(&root.join("web/dist/app.js")));
        assert!(scope.allows(&root.join("api/dist/app.js")));
        assert!(scope.allows(&root.join("web/keep.gen.ts")));
        assert!(!scope.allows(&root.join("web/other.gen.ts")));
        let listed = listed(&scope);
        assert!(listed.contains(&"web/keep.gen.ts".to_string()));
        assert!(!listed.contains(&"web/other.gen.ts".to_string()));
        assert!(!listed.contains(&"web/dist/app.js".to_string()));
    }

    #[test]
    fn secrets_are_hidden_without_any_ignore_file_but_templates_stay() {
        let dir = tree(&[
            (".env", "TOKEN=x"),
            (".env.local", "TOKEN=x"),
            (".env.example", "TOKEN="),
            ("deploy/server.pem", "x"),
            ("home/.ssh/config", "x"),
            ("home/.npmrc", "x"),
            ("keys/id_ed25519", "x"),
            ("src/keys.rs", "pub fn keys() {}"),
        ]);
        let scope = Scope::new(dir.path()).unwrap();
        assert_eq!(listed(&scope), [".env.example", "src/keys.rs"]);
        let root = scope.root().to_path_buf();
        for hidden in [".env", ".env.local", "home/.ssh/config", "keys/id_ed25519"] {
            assert!(!scope.allows(&root.join(hidden)), "{hidden}");
        }
    }

    #[test]
    fn a_whitelist_rule_cannot_reveal_a_secret() {
        let dir = tree(&[(".gitignore", "!.env\n"), (".env", "TOKEN=x")]);
        let scope = Scope::new(dir.path()).unwrap();
        assert!(!scope.allows(&scope.root().join(".env")));
        assert_eq!(listed(&scope), [".gitignore"]);
    }

    #[test]
    fn git_dir_is_hidden_but_other_dotfiles_are_listed() {
        let dir = tree(&[
            (".git/config", "x"),
            (".github/workflows/ci.yml", "x"),
            (".nvmrc", "26"),
        ]);
        let scope = Scope::new(dir.path()).unwrap();
        assert_eq!(listed(&scope), [".github/workflows/ci.yml", ".nvmrc"]);
        assert!(!scope.allows(&scope.root().join(".git/config")));
    }

    #[test]
    fn paths_outside_the_root_are_never_allowed() {
        let dir = tree(&[("a/in.rs", "x")]);
        let scope = Scope::new(&dir.path().join("a")).unwrap();
        assert!(!scope.allows(dir.path()));
        assert!(!scope.allows(Path::new("/etc/hosts")));
    }

    #[test]
    fn listing_a_subdirectory_applies_ignore_files_above_it() {
        let dir = tree(&[
            (".gitignore", "*.snap\n"),
            ("pkg/a.rs", "x"),
            ("pkg/a.snap", "x"),
        ]);
        let scope = Scope::new(dir.path()).unwrap();
        let under = scope.root().join("pkg");
        let files: Vec<_> = scope
            .files(Some(&under))
            .iter()
            .map(|p| scope.relative(p).unwrap().display().to_string())
            .collect();
        assert_eq!(files, ["pkg/a.rs"]);
    }

    #[test]
    fn a_missing_or_file_root_is_an_error() {
        let dir = tree(&[("f", "x")]);
        assert!(matches!(
            Scope::new(&dir.path().join("nope")),
            Err(ScopeError::Root { .. })
        ));
        assert!(matches!(
            Scope::new(&dir.path().join("f")),
            Err(ScopeError::NotDir(_))
        ));
    }
}
