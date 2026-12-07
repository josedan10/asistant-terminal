//! Images pasted or dropped into a prompt. The prompt wire is text, so the bytes are written as
//! files under `<cwd>/.rook/attachments` and the prompt names their paths.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;

pub const MAX_IMAGES: usize = 4;
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// Sent when there are images and no text. Kept in step with `promptImages.ts`.
pub const IMAGE_ONLY_TEXT: &str = "Look at the attached images.";

/// The file extension for `bytes`, judged by magic bytes (never by a name or a claimed type).
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// `text` with the saved files listed after it; the fixed sentence stands in for no text.
pub fn compose(text: &str, paths: &[String]) -> String {
    if paths.is_empty() {
        return text.to_string();
    }
    let text = text.trim();
    let list: Vec<String> = paths.iter().map(|p| format!("- {p}")).collect();
    format!(
        "{}\n\nRead these image files:\n{}",
        if text.is_empty() {
            IMAGE_ONLY_TEXT
        } else {
            text
        },
        list.join("\n")
    )
}

fn unique_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Decode and check every image first, so a bad one writes nothing.
fn decode(images: &[String]) -> Result<Vec<(Vec<u8>, &'static str)>, String> {
    if images.len() > MAX_IMAGES {
        return Err(format!("at most {MAX_IMAGES} images"));
    }
    images
        .iter()
        .map(|b64| {
            if b64.len() / 4 * 3 > MAX_BYTES + 3 {
                return Err("an image is too large".to_string());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|_| "an image is not valid base64".to_string())?;
            if bytes.len() > MAX_BYTES {
                return Err("an image is too large".into());
            }
            let ext = sniff(&bytes).ok_or("only PNG, JPEG, WebP and GIF images are accepted")?;
            Ok((bytes, ext))
        })
        .collect()
}

/// Write `images` (base64) to `<cwd>/.rook/attachments/<id>.<ext>` at mode 0600 and return the
/// absolute paths. A path that does not canonicalize inside that directory is refused.
pub fn save(cwd: &Path, images: &[String]) -> Result<Vec<String>, String> {
    if !cwd.is_absolute() {
        return Err("the session folder must be an absolute path".into());
    }
    let decoded = decode(images)?;
    if decoded.is_empty() {
        return Ok(Vec::new());
    }
    let root = cwd
        .canonicalize()
        .map_err(|e| format!("session folder: {e}"))?;
    let dir = root.join(".rook").join("attachments");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("could not create the attachments folder: {e}"))?;
    // `.rook` or `attachments` may be a symlink out of the folder.
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    if !dir.starts_with(&root) {
        return Err("the attachments folder is outside the session folder".into());
    }
    // Keep the files out of `git status`.
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(&ignore, "*\n");
    }
    let mut written: Vec<PathBuf> = Vec::new();
    for (bytes, ext) in decoded {
        let path = dir.join(format!("{}.{ext}", unique_id()));
        // `create_new` fails on an existing file or symlink instead of following it.
        let result = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let real = path.canonicalize().map_err(|e| e.to_string())?;
                if real.parent() == Some(dir.as_path()) {
                    Ok(real)
                } else {
                    Err("the image path is outside the attachments folder".to_string())
                }
            });
        match result {
            Ok(real) => written.push(real),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                for p in &written {
                    let _ = std::fs::remove_file(p);
                }
                return Err(format!("could not save the image: {e}"));
            }
        }
    }
    Ok(written
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";
    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    #[test]
    fn sniffs_the_four_types_by_magic_bytes() {
        assert_eq!(sniff(PNG), Some("png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(sniff(b"GIF89a.."), Some("gif"));
        assert_eq!(sniff(b"GIF87a.."), Some("gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(sniff(b"<svg xmlns=''/>"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn saves_private_files_and_returns_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = save(dir.path(), &[b64(PNG), b64(b"GIF89a..")]).unwrap();
        assert_eq!(paths.len(), 2);
        let root = dir.path().canonicalize().unwrap().join(".rook/attachments");
        for (p, ext) in paths.iter().zip(["png", "gif"]) {
            let p = Path::new(p);
            assert!(p.is_absolute() && p.starts_with(&root), "{p:?}");
            assert_eq!(p.extension().unwrap(), ext);
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_ne!(paths[0], paths[1]);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), PNG);
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "*\n"
        );
    }

    #[test]
    fn refuses_anything_that_is_not_a_supported_image_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let err = save(dir.path(), &[b64(PNG), b64(b"#!/bin/sh\necho hi")]).unwrap_err();
        assert!(err.contains("PNG, JPEG"), "{err}");
        assert!(save(dir.path(), &["not base64!!".into()]).is_err());
        assert!(!dir.path().join(".rook").exists());
    }

    #[test]
    fn refuses_too_many_and_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let many = vec![b64(PNG); MAX_IMAGES + 1];
        assert!(save(dir.path(), &many).unwrap_err().contains("at most"));
        let mut big = PNG.to_vec();
        big.resize(MAX_BYTES + 1, 0);
        assert!(
            save(dir.path(), &[b64(&big)])
                .unwrap_err()
                .contains("too large")
        );
    }

    #[test]
    fn refuses_a_relative_folder() {
        assert!(save(Path::new("relative"), &[b64(PNG)]).is_err());
    }

    #[test]
    fn refuses_an_attachments_folder_that_links_outside() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".rook")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".rook/attachments")).unwrap();
        let err = save(dir.path(), &[b64(PNG)]).unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn composes_the_note_and_a_fixed_sentence_for_no_text() {
        let p = vec!["/w/a.png".to_string(), "/w/b.png".to_string()];
        assert_eq!(
            compose("  fix this ", &p),
            "fix this\n\nRead these image files:\n- /w/a.png\n- /w/b.png"
        );
        assert_eq!(
            compose("", &p[..1]),
            "Look at the attached images.\n\nRead these image files:\n- /w/a.png"
        );
        assert_eq!(compose("plain", &[]), "plain");
    }
}
