//! `read_file`: one in-scope text file, with line numbers, capped so a huge file cannot flood the
//! agent's context.

use crate::ToolError;
use crate::scope::Scope;

/// Most lines one call returns.
pub const MAX_LINES: usize = 2_000;
/// Most bytes of file text one call returns.
pub const MAX_BYTES: usize = 100 * 1024;
/// Longest line shown in full; longer ones are cut.
pub const MAX_LINE_CHARS: usize = 2_000;
/// Files bigger than this are refused (generated or data files).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Lines `start..=end` (1-based) of `path`, numbered like `cat -n`.
pub fn read_file(
    scope: &Scope,
    path: &str,
    start: Option<usize>,
    end: Option<usize>,
) -> Result<String, ToolError> {
    let file = scope.resolve(path)?;
    if !file.is_file() {
        return Err(ToolError::NotAFile(path.into()));
    }
    let len = file.metadata()?.len();
    if len > MAX_FILE_BYTES {
        return Err(ToolError::TooLarge(path.into(), len));
    }
    let bytes = std::fs::read(&file)?;
    if bytes[..bytes.len().min(8 * 1024)].contains(&0) {
        return Err(ToolError::Binary(path.into()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    let start = start.unwrap_or(1).max(1);
    if total > 0 && start > total {
        return Err(ToolError::InvalidArgument(format!(
            "start_line {start} is past the end ({total} lines)"
        )));
    }
    let end = end.unwrap_or(usize::MAX).min(total);
    if end < start && total > 0 {
        return Err(ToolError::InvalidArgument(format!(
            "end_line {end} is before start_line {start}"
        )));
    }

    let mut out = String::new();
    let mut last = start.saturating_sub(1);
    for (i, line) in text.lines().enumerate().skip(start - 1) {
        let n = i + 1;
        if n > end || n - start >= MAX_LINES || out.len() >= MAX_BYTES {
            break;
        }
        let shown = match line.char_indices().nth(MAX_LINE_CHARS) {
            Some((cut, _)) => format!("{}…", &line[..cut]),
            None => line.to_string(),
        };
        out.push_str(&format!("{n:>6}\t{shown}\n"));
        last = n;
    }
    if last < end {
        out.push_str(&format!(
            "[truncated: showing lines {start}-{last} of {total}; call again with start_line {}]\n",
            last + 1
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope_with(files: &[(&str, &[u8])]) -> (tempfile::TempDir, Scope) {
        let dir = tempfile::tempdir().unwrap();
        for (path, body) in files {
            let p = dir.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let scope = Scope::new(dir.path()).unwrap();
        (dir, scope)
    }

    #[test]
    fn returns_numbered_lines_and_ranges() {
        let (_d, s) = scope_with(&[("src/a.rs", b"one\ntwo\nthree\n")]);
        assert_eq!(
            read_file(&s, "src/a.rs", None, None).unwrap(),
            "     1\tone\n     2\ttwo\n     3\tthree\n"
        );
        assert_eq!(
            read_file(&s, "src/a.rs", Some(2), Some(2)).unwrap(),
            "     2\ttwo\n"
        );
        let abs = s.root().join("src/a.rs").display().to_string();
        assert!(
            read_file(&s, &abs, Some(3), None)
                .unwrap()
                .contains("three")
        );
    }

    #[test]
    fn long_files_are_capped_with_a_note_to_continue() {
        let body: String = (1..=MAX_LINES + 5).map(|n| format!("l{n}\n")).collect();
        let (_d, s) = scope_with(&[("big.txt", body.as_bytes())]);
        let out = read_file(&s, "big.txt", None, None).unwrap();
        assert_eq!(out.lines().count(), MAX_LINES + 1);
        assert!(out.ends_with(&format!(
            "[truncated: showing lines 1-{MAX_LINES} of {}; call again with start_line {}]\n",
            MAX_LINES + 5,
            MAX_LINES + 1
        )));

        let wide = "x".repeat(MAX_LINE_CHARS + 10);
        let wide_body: String = (0..100).map(|_| format!("{wide}\n")).collect();
        let (_d, s) = scope_with(&[("wide.txt", wide_body.as_bytes())]);
        let out = read_file(&s, "wide.txt", None, None).unwrap();
        assert!(out.lines().next().unwrap().ends_with('…'));
        assert!(out.len() < MAX_BYTES + 2 * MAX_LINE_CHARS + 200);
        assert!(out.contains("[truncated"));
    }

    #[test]
    fn out_of_scope_paths_look_like_missing_ones() {
        let (dir, s) = scope_with(&[
            (".gitignore", b"secret/\n"),
            ("secret/plan.md", b"x"),
            (".env", b"TOKEN=x"),
            ("ok.md", b"x"),
        ]);
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("x.txt"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path().join("x.txt"), dir.path().join("link.txt"))
            .unwrap();
        for path in [
            "secret/plan.md",
            ".env",
            "link.txt",
            "../x.txt",
            "/etc/hosts",
            "nope.md",
        ] {
            let err = read_file(&s, path, None, None).unwrap_err();
            assert!(matches!(err, ToolError::NotFound(_)), "{path}: {err}");
        }
        assert!(read_file(&s, "ok.md", None, None).is_ok());
    }

    #[test]
    fn binaries_directories_and_bad_ranges_are_errors() {
        let (_d, s) = scope_with(&[("img.png", b"\x89PNG\0\0"), ("dir/a.txt", b"a\nb\n")]);
        assert!(matches!(
            read_file(&s, "img.png", None, None),
            Err(ToolError::Binary(_))
        ));
        assert!(matches!(
            read_file(&s, "dir", None, None),
            Err(ToolError::NotAFile(_))
        ));
        assert!(matches!(
            read_file(&s, "dir/a.txt", Some(5), None),
            Err(ToolError::InvalidArgument(_))
        ));
        assert!(matches!(
            read_file(&s, "dir/a.txt", Some(2), Some(1)),
            Err(ToolError::InvalidArgument(_))
        ));
    }

    #[test]
    fn empty_files_read_as_empty() {
        let (_d, s) = scope_with(&[("empty.txt", b"")]);
        assert_eq!(read_file(&s, "empty.txt", None, None).unwrap(), "");
    }
}
