//! `repo_map`: a compact outline of the in-scope source files (definitions and their lines),
//! parsed with tree-sitter and trimmed to a token budget.
//!
//! Files are listed in path order. Ranking by the reference graph comes with the context packs
//! (Phase 6).

use std::path::Path;

use tree_sitter::{Language, Node, Parser};

use crate::ToolError;
use crate::scope::Scope;

/// Rough characters per token, to turn a token budget into an output size.
pub const CHARS_PER_TOKEN: usize = 4;
/// Most tokens one map may use, whatever the caller asks.
pub const MAX_TOKENS: usize = 20_000;
/// Source files bigger than this are listed without an outline (likely generated).
pub const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
/// Nesting shown: top-level items, their members, and one more level.
const MAX_DEPTH: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
}

impl Lang {
    pub fn of(path: &Path) -> Option<Self> {
        Some(match path.extension()?.to_str()? {
            "rs" => Lang::Rust,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "py" | "pyi" => Lang::Python,
            "go" => Lang::Go,
            _ => return None,
        })
    }

    fn grammar(self) -> Language {
        match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
}

/// One definition: nesting depth, label (`fn start`, `class Foo`) and 1-based line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub depth: usize,
    pub label: String,
    pub line: usize,
}

fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

fn field<'a>(node: Node, name: &str, src: &'a str) -> Option<&'a str> {
    node.child_by_field_name(name).map(|n| text(n, src))
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The label for a definition node, and the node whose children hold its members.
fn definition<'t>(lang: Lang, node: Node<'t>, src: &str) -> Option<(String, Option<Node<'t>>)> {
    let named = |kw: &str| field(node, "name", src).map(|n| format!("{kw} {n}"));
    let body = node.child_by_field_name("body");
    Some(match (lang, node.kind()) {
        (Lang::Rust, "function_item" | "function_signature_item") => (named("fn")?, None),
        (Lang::Rust, "struct_item") => (named("struct")?, None),
        (Lang::Rust, "enum_item") => (named("enum")?, None),
        (Lang::Rust, "union_item") => (named("union")?, None),
        (Lang::Rust, "type_item") => (named("type")?, None),
        (Lang::Rust, "const_item") => (named("const")?, None),
        (Lang::Rust, "static_item") => (named("static")?, None),
        (Lang::Rust, "macro_definition") => (named("macro_rules!")?, None),
        (Lang::Rust, "trait_item") => (named("trait")?, body),
        (Lang::Rust, "mod_item") => (named("mod")?, body),
        (Lang::Rust, "impl_item") => {
            let ty = squash(field(node, "type", src)?);
            let label = match field(node, "trait", src) {
                Some(t) => format!("impl {} for {ty}", squash(t)),
                None => format!("impl {ty}"),
            };
            (label, body)
        }
        (
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
            "function_declaration" | "generator_function_declaration",
        ) => (named("function")?, None),
        (
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
            "class_declaration" | "abstract_class_declaration",
        ) => (named("class")?, body),
        (Lang::TypeScript | Lang::Tsx | Lang::JavaScript, "method_definition") => {
            (format!("method {}", field(node, "name", src)?), None)
        }
        (Lang::TypeScript | Lang::Tsx, "abstract_method_signature" | "method_signature") => {
            (format!("method {}", field(node, "name", src)?), None)
        }
        (Lang::TypeScript | Lang::Tsx, "interface_declaration") => (named("interface")?, None),
        (Lang::TypeScript | Lang::Tsx, "type_alias_declaration") => (named("type")?, None),
        (Lang::TypeScript | Lang::Tsx, "enum_declaration") => (named("enum")?, None),
        (Lang::TypeScript | Lang::Tsx, "internal_module") => (named("namespace")?, body),
        (Lang::Python, "function_definition") => (named("def")?, None),
        (Lang::Python, "class_definition") => (named("class")?, body),
        (Lang::Go, "function_declaration") => (named("func")?, None),
        (Lang::Go, "method_declaration") => {
            let receiver = squash(field(node, "receiver", src)?);
            (
                format!("func {receiver} {}", field(node, "name", src)?),
                None,
            )
        }
        (Lang::Go, "type_spec" | "type_alias") => (named("type")?, None),
        _ => return None,
    })
}

/// Nodes that only wrap definitions (`export …`, decorators, `type (…)` groups): look inside.
fn transparent(lang: Lang, kind: &str) -> bool {
    matches!(
        (lang, kind),
        (
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript,
            "export_statement"
        ) | (Lang::Python, "decorated_definition")
            | (Lang::Go, "type_declaration")
    )
}

/// `const name = () => …` / `const name = function …` at the top of a JS/TS module.
fn function_constant(lang: Lang, node: Node, src: &str) -> Vec<String> {
    if !matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
        || !matches!(node.kind(), "lexical_declaration" | "variable_declaration")
    {
        return Vec::new();
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|d| d.kind() == "variable_declarator")
        .filter(|d| {
            d.child_by_field_name("value").is_some_and(|v| {
                matches!(
                    v.kind(),
                    "arrow_function" | "function_expression" | "function"
                )
            })
        })
        .filter_map(|d| field(d, "name", src).map(|n| format!("const {n}")))
        .collect()
}

fn walk(lang: Lang, node: Node, src: &str, depth: usize, out: &mut Vec<Item>) {
    if depth >= MAX_DEPTH {
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let line = child.start_position().row + 1;
        if transparent(lang, child.kind()) {
            walk(lang, child, src, depth, out);
        } else if let Some((label, members)) = definition(lang, child, src) {
            out.push(Item { depth, label, line });
            if let Some(members) = members {
                walk(lang, members, src, depth + 1, out);
            }
        } else {
            for label in function_constant(lang, child, src) {
                out.push(Item { depth, label, line });
            }
        }
    }
}

/// The definitions in one source text.
pub fn outline(lang: Lang, src: &str) -> Vec<Item> {
    let mut parser = Parser::new();
    if parser.set_language(&lang.grammar()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk(lang, tree.root_node(), src, 0, &mut out);
    out
}

/// The outline of every in-scope source file under `path` (the root when `None`), at most
/// `max_tokens` (default [`crate::DEFAULT_PACK_TOKEN_BUDGET`]) long.
pub fn repo_map(
    scope: &Scope,
    path: Option<&str>,
    max_tokens: Option<usize>,
) -> Result<String, ToolError> {
    let under = path.map(|p| scope.resolve(p)).transpose()?;
    let budget = max_tokens
        .unwrap_or(crate::DEFAULT_PACK_TOKEN_BUDGET)
        .clamp(1, MAX_TOKENS)
        * CHARS_PER_TOKEN;
    let files: Vec<_> = match &under {
        Some(p) if p.is_file() => vec![p.clone()],
        _ => scope.files(under.as_deref()),
    };
    let sources: Vec<_> = files
        .into_iter()
        .filter_map(|f| Lang::of(&f).map(|l| (f, l)))
        .collect();
    let total = sources.len();
    let mut out = String::new();
    for (shown, (file, lang)) in sources.into_iter().enumerate() {
        let rel = scope.relative(&file).unwrap_or(&file).display().to_string();
        let mut block = format!("{rel}\n");
        let small = file.metadata().is_ok_and(|m| m.len() <= MAX_SOURCE_BYTES);
        if let Some(src) = small.then(|| std::fs::read_to_string(&file).ok()).flatten() {
            for item in outline(lang, &src) {
                let indent = "  ".repeat(item.depth + 1);
                block.push_str(&format!("{indent}{}  L{}\n", item.label, item.line));
            }
        }
        if out.len() + block.len() > budget {
            out.push_str(&format!(
                "[truncated: {} more source files; pass a path or a larger max_tokens]\n",
                total - shown
            ));
            break;
        }
        out.push_str(&block);
    }
    if total == 0 {
        out.push_str("no source files in scope\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(lang: Lang, src: &str) -> Vec<String> {
        outline(lang, src)
            .into_iter()
            .map(|i| format!("{}{} L{}", "  ".repeat(i.depth), i.label, i.line))
            .collect()
    }

    #[test]
    fn rust_items_impls_traits_and_modules() {
        let src = r#"
pub struct Scope { root: u8 }
enum Kind { A }
pub trait Tool { fn call(&self); }
impl Scope {
    pub fn new() -> Self { todo!() }
    fn helper(&self) {}
}
impl std::fmt::Display for Scope { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { Ok(()) } }
mod inner { pub fn deep() {} }
const MAX: usize = 1;
macro_rules! m { () => {} }
"#;
        assert_eq!(
            labels(Lang::Rust, src),
            [
                "struct Scope L2",
                "enum Kind L3",
                "trait Tool L4",
                "  fn call L4",
                "impl Scope L5",
                "  fn new L6",
                "  fn helper L7",
                "impl std::fmt::Display for Scope L9",
                "  fn fmt L9",
                "mod inner L10",
                "  fn deep L10",
                "const MAX L11",
                "macro_rules! m L12",
            ]
        );
    }

    #[test]
    fn typescript_exports_classes_and_function_constants() {
        let src = "export interface Props { a: string }\n\
                   export type Id = string;\n\
                   export class Store {\n  load() {}\n  static of() {}\n}\n\
                   export function render() {}\n\
                   export const useThing = () => 1;\n\
                   const value = 3;\n\
                   enum Mode { A }\n";
        assert_eq!(
            labels(Lang::TypeScript, src),
            [
                "interface Props L1",
                "type Id L2",
                "class Store L3",
                "  method load L4",
                "  method of L5",
                "function render L7",
                "const useThing L8",
                "enum Mode L10",
            ]
        );
        let tsx = "export default function App() { return <div/>; }\n";
        assert_eq!(labels(Lang::Tsx, tsx), ["function App L1"]);
    }

    #[test]
    fn python_and_go_definitions() {
        let py = "import os\n\n@dataclass\nclass User:\n    def name(self):\n        pass\n\ndef main():\n    pass\n";
        assert_eq!(
            labels(Lang::Python, py),
            ["class User L4", "  def name L5", "def main L8"]
        );
        let go = "package main\n\ntype Server struct{}\n\ntype (\n\tID string\n)\n\nfunc (s *Server) Start() {}\n\nfunc main() {}\n";
        assert_eq!(
            labels(Lang::Go, go),
            [
                "type Server L3",
                "type ID L6",
                "func (s *Server) Start L9",
                "func main L11",
            ]
        );
    }

    #[test]
    fn broken_source_still_outlines_what_parses() {
        assert_eq!(
            labels(Lang::Rust, "fn ok() {}\nfn broken( {\n"),
            ["fn ok L1"]
        );
        assert!(labels(Lang::Python, "").is_empty());
    }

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

    #[test]
    fn map_lists_in_scope_sources_under_a_path() {
        let (_d, s) = scope_with(&[
            (".gitignore", "gen/\n"),
            ("README.md", "# hi"),
            ("src/lib.rs", "pub fn api() {}\n"),
            ("src/util.py", "def helper():\n    pass\n"),
            ("gen/out.rs", "fn hidden() {}\n"),
            ("web/app.ts", "export function boot() {}\n"),
        ]);
        assert_eq!(
            repo_map(&s, None, None).unwrap(),
            "src/lib.rs\n  fn api  L1\nsrc/util.py\n  def helper  L1\nweb/app.ts\n  function boot  L1\n"
        );
        assert_eq!(
            repo_map(&s, Some("web"), None).unwrap(),
            "web/app.ts\n  function boot  L1\n"
        );
        assert_eq!(
            repo_map(&s, Some("src/lib.rs"), None).unwrap(),
            "src/lib.rs\n  fn api  L1\n"
        );
        assert!(matches!(
            repo_map(&s, Some("gen"), None),
            Err(ToolError::NotFound(_))
        ));
    }

    #[test]
    fn map_respects_the_token_budget() {
        let files: Vec<(String, String)> = (0..40)
            .map(|n| {
                (
                    format!("src/m{n:02}.rs"),
                    format!("pub fn function_number_{n}() {{}}\n"),
                )
            })
            .collect();
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_str()))
            .collect();
        let (_d, s) = scope_with(&refs);
        let out = repo_map(&s, None, Some(50)).unwrap();
        assert!(out.len() <= 50 * CHARS_PER_TOKEN + 100, "{}", out.len());
        assert!(out.starts_with("src/m00.rs\n"));
        assert!(
            out.trim_end()
                .ends_with("pass a path or a larger max_tokens]")
        );
        let full = repo_map(&s, None, Some(MAX_TOKENS)).unwrap();
        assert!(!full.contains("[truncated"));
        assert_eq!(full.lines().count(), 80);
    }

    #[test]
    fn map_without_sources_says_so() {
        let (_d, s) = scope_with(&[("notes.md", "x")]);
        assert_eq!(
            repo_map(&s, None, None).unwrap(),
            "no source files in scope\n"
        );
    }
}
