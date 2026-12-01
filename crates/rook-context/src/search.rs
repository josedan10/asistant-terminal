//! `search`: ripgrep's engine over the in-scope files.

use globset::{GlobBuilder, GlobMatcher};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};

use crate::ToolError;
use crate::read::MAX_FILE_BYTES;
use crate::scope::Scope;

/// Matches returned when the caller does not say.
pub const DEFAULT_MAX_RESULTS: usize = 100;
/// Hard cap on matches per call.
pub const MAX_RESULTS: usize = 200;
/// Longest matching line shown in full.
pub const MAX_MATCH_CHARS: usize = 300;

#[derive(Debug, Default, Clone)]
pub struct Query {
    pub pattern: String,
    /// Match `pattern` as plain text instead of a regex.
    pub literal: bool,
    pub case_insensitive: bool,
    /// Only search under this in-scope directory (or file).
    pub path: Option<String>,
    /// Only files whose root-relative path matches (`*.rs`, `src/**/*.ts`). Without a `/` it
    /// matches the file name at any depth.
    pub glob: Option<String>,
    pub max_results: Option<usize>,
}

fn glob_matcher(glob: &str) -> Result<GlobMatcher, ToolError> {
    let pattern = if glob.contains('/') {
        glob.to_string()
    } else {
        format!("**/{glob}")
    };
    GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| ToolError::InvalidArgument(format!("bad glob {glob:?}: {e}")))
}

fn cut(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    match line.char_indices().nth(MAX_MATCH_CHARS) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    }
}

/// `path:line: text` for each match, in path order.
pub fn search(scope: &Scope, q: &Query) -> Result<String, ToolError> {
    if q.pattern.is_empty() {
        return Err(ToolError::InvalidArgument("pattern is empty".into()));
    }
    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(q.literal)
        .case_insensitive(q.case_insensitive)
        .build(&q.pattern)
        .map_err(|e| ToolError::InvalidArgument(format!("bad pattern: {e}")))?;
    let glob = q.glob.as_deref().map(glob_matcher).transpose()?;
    let under = q.path.as_deref().map(|p| scope.resolve(p)).transpose()?;
    let limit = q
        .max_results
        .unwrap_or(DEFAULT_MAX_RESULTS)
        .clamp(1, MAX_RESULTS);

    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .binary_detection(BinaryDetection::quit(0))
        .build();
    let mut out = String::new();
    let mut hits = 0;
    let files = match &under {
        Some(p) if p.is_file() => vec![p.clone()],
        _ => scope.files(under.as_deref()),
    };
    for file in files {
        if hits >= limit {
            break;
        }
        let Some(rel) = scope.relative(&file) else {
            continue;
        };
        if glob.as_ref().is_some_and(|g| !g.is_match(rel)) {
            continue;
        }
        if file.metadata().map_or(true, |m| m.len() > MAX_FILE_BYTES) {
            continue;
        }
        let shown = rel.display().to_string();
        // Unreadable files are skipped, like ripgrep does.
        let _ = searcher.search_path(
            &matcher,
            &file,
            Lossy(|line_number, line| {
                out.push_str(&format!("{shown}:{line_number}: {}\n", cut(line)));
                hits += 1;
                Ok(hits < limit)
            }),
        );
    }
    if hits == 0 {
        return Ok("no matches\n".into());
    }
    if hits >= limit {
        out.push_str(&format!(
            "[stopped after {limit} matches; narrow the pattern, path or glob]\n"
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope_with(files: &[(&str, &str)]) -> (tempfile::TempDir, Scope) {
        let dir = tempfile::tempdir().unwrap();
        for (path, body) in files {
            let p = dir.path().join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let scope = Scope::new(dir.path()).unwrap();
        (dir, scope)
    }

    fn q(pattern: &str) -> Query {
        Query {
            pattern: pattern.into(),
            ..Default::default()
        }
    }

    #[test]
    fn finds_regex_matches_with_path_and_line() {
        let (_d, s) = scope_with(&[
            ("src/a.rs", "fn alpha() {}\nfn beta() {}\n"),
            ("src/b.rs", "// nothing\nfn gamma() {}\n"),
        ]);
        assert_eq!(
            search(&s, &q(r"fn (alpha|gamma)")).unwrap(),
            "src/a.rs:1: fn alpha() {}\nsrc/b.rs:2: fn gamma() {}\n"
        );
    }

    #[test]
    fn literal_and_case_insensitive_options() {
        let (_d, s) = scope_with(&[("a.txt", "a.b(c)\nA.B(C)\naxb(c)\n")]);
        let literal = Query {
            literal: true,
            ..q("a.b(c)")
        };
        assert_eq!(search(&s, &literal).unwrap(), "a.txt:1: a.b(c)\n");
        let both = Query {
            case_insensitive: true,
            ..literal
        };
        assert_eq!(
            search(&s, &both).unwrap(),
            "a.txt:1: a.b(c)\na.txt:2: A.B(C)\n"
        );
    }

    #[test]
    fn respects_scope_path_and_glob() {
        let (_d, s) = scope_with(&[
            (".gitignore", "dist/\n"),
            (".env", "needle=secret"),
            ("dist/app.js", "needle"),
            ("web/app.ts", "needle"),
            ("web/app.test.ts", "needle"),
            ("api/main.rs", "needle"),
        ]);
        assert_eq!(
            search(&s, &q("needle")).unwrap(),
            "api/main.rs:1: needle\nweb/app.test.ts:1: needle\nweb/app.ts:1: needle\n"
        );
        let in_web = Query {
            path: Some("web".into()),
            glob: Some("*.test.ts".into()),
            ..q("needle")
        };
        assert_eq!(search(&s, &in_web).unwrap(), "web/app.test.ts:1: needle\n");
        let one_file = Query {
            path: Some("api/main.rs".into()),
            ..q("needle")
        };
        assert_eq!(search(&s, &one_file).unwrap(), "api/main.rs:1: needle\n");
        let hidden = Query {
            path: Some("dist".into()),
            ..q("needle")
        };
        assert!(matches!(search(&s, &hidden), Err(ToolError::NotFound(_))));
    }

    #[test]
    fn results_are_capped_and_long_lines_cut() {
        let many: String = (0..50).map(|n| format!("hit {n}\n")).collect();
        let long = format!("hit {}\n", "x".repeat(MAX_MATCH_CHARS * 2));
        let (_d, s) = scope_with(&[("a.txt", &many), ("b.txt", &long)]);
        let capped = Query {
            max_results: Some(3),
            ..q("hit")
        };
        let out = search(&s, &capped).unwrap();
        assert_eq!(out.lines().count(), 4);
        assert!(out.ends_with("[stopped after 3 matches; narrow the pattern, path or glob]\n"));
        let only_b = Query {
            glob: Some("b.txt".into()),
            ..q("hit")
        };
        let line = search(&s, &only_b).unwrap();
        assert!(line.trim_end().ends_with('…'));
        assert!(line.chars().count() < MAX_MATCH_CHARS + 20);
    }

    #[test]
    fn bad_input_and_no_matches() {
        let (_d, s) = scope_with(&[("a.txt", "x"), ("bin.dat", "needle\0bin")]);
        assert_eq!(search(&s, &q("needle")).unwrap(), "no matches\n");
        assert!(matches!(
            search(&s, &q("(")),
            Err(ToolError::InvalidArgument(_))
        ));
        assert!(matches!(
            search(&s, &q("")),
            Err(ToolError::InvalidArgument(_))
        ));
        let bad_glob = Query {
            glob: Some("[".into()),
            ..q("x")
        };
        assert!(matches!(
            search(&s, &bad_glob),
            Err(ToolError::InvalidArgument(_))
        ));
    }
}
