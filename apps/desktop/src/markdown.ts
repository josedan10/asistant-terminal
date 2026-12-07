/**
 * The markdown agents write in their replies, parsed into blocks and inline spans for React to
 * render. Never HTML: raw tags stay text, so a reply cannot inject markup into the window.
 * Covers what agents use: headings, paragraphs, lists (nested), fenced code, quotes, tables, rules,
 * and `code`, **bold**, *italic*, ~~struck~~ and [links](url).
 */

export type Inline =
  | { t: "text"; text: string }
  | { t: "code"; text: string }
  | { t: "strong" | "em" | "del"; children: Inline[] }
  | { t: "link"; href: string; children: Inline[] };

export type Align = "left" | "center" | "right" | null;

export type Block =
  | { t: "heading"; level: number; children: Inline[] }
  | { t: "paragraph"; children: Inline[] }
  | { t: "code"; lang: string; text: string }
  | { t: "quote"; children: Block[] }
  | { t: "list"; ordered: boolean; start: number; items: Block[][] }
  | { t: "table"; align: Align[]; head: Inline[][]; rows: Inline[][][] }
  | { t: "rule" };

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([\w+#.-]*)/;
const HEADING = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/;
const RULE = /^ {0,3}([-*_])(\s*\1){2,}\s*$/;
const QUOTE = /^ {0,3}>\s?/;
const ITEM = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const TABLE_SEP = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

const blank = (l: string) => l.trim() === "";

/** The cells of a table row: `| a | b |` → `["a", "b"]`; `\|` is a literal bar. */
function cells(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
  return s.split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, "|"));
}

function alignOf(cell: string): Align {
  const l = cell.startsWith(":");
  const r = cell.endsWith(":");
  return l && r ? "center" : r ? "right" : l ? "left" : null;
}

const isTableStart = (lines: string[], i: number) =>
  (lines[i] ?? "").includes("|") &&
  TABLE_SEP.test(lines[i + 1] ?? "") &&
  (lines[i + 1] ?? "").includes("-");

/** A line that ends a paragraph because a block of another kind starts on it. */
function startsBlock(lines: string[], i: number): boolean {
  const l = lines[i] ?? "";
  return (
    FENCE.test(l) ||
    HEADING.test(l) ||
    RULE.test(l) ||
    QUOTE.test(l) ||
    ITEM.test(l) ||
    isTableStart(lines, i)
  );
}

const indentOf = (l: string) => (l.match(/^\s*/)?.[0] ?? "").replace(/\t/g, "    ").length;

/** Drop up to `n` columns of leading spaces. */
const dedent = (l: string, n: number) => {
  const expanded = l.replace(/^\s+/, (ws) => ws.replace(/\t/g, "    "));
  const cut = Math.min(n, indentOf(expanded));
  return expanded.slice(cut);
};

function parseList(lines: string[], i: number): { block: Block; next: number } {
  const first = ITEM.exec(lines[i] ?? "") as RegExpExecArray;
  const base = indentOf(first[1] ?? "");
  const marker = first[2] ?? "-";
  const ordered = /\d/.test(marker);
  const items: Block[][] = [];
  let body: string[] = [];
  const flush = () => {
    if (body.length > 0) items.push(parseBlocks(body.join("\n")));
    body = [];
  };
  let j = i;
  while (j < lines.length) {
    const l = lines[j] ?? "";
    const m = ITEM.exec(l);
    if (m && indentOf(m[1] ?? "") <= base && /\d/.test(m[2] ?? "") === ordered) {
      flush();
      body.push(m[3] ?? "");
      j++;
      continue;
    }
    if (blank(l)) {
      // A blank line stays in the list only if the list goes on after it.
      const after = lines[j + 1] ?? "";
      if (!blank(after) && (indentOf(after) > base || ITEM.exec(after)?.[1]?.length === base)) {
        body.push("");
        j++;
        continue;
      }
      break;
    }
    if (indentOf(l) > base) {
      body.push(dedent(l, base + 2));
      j++;
      continue;
    }
    // A lazy continuation of the item's paragraph.
    if (!startsBlock(lines, j) && body.length > 0 && !blank(body.at(-1) ?? "")) {
      body.push(l.trim());
      j++;
      continue;
    }
    break;
  }
  flush();
  const start = ordered ? Number.parseInt(marker, 10) : 1;
  return { block: { t: "list", ordered, start, items }, next: j };
}

/** Parse a whole reply into blocks. */
export function parseBlocks(src: string): Block[] {
  const lines = src.replace(/\r\n?/g, "\n").split("\n");
  const out: Block[] = [];
  let i = 0;
  while (i < lines.length) {
    const l = lines[i] ?? "";
    if (blank(l)) {
      i++;
      continue;
    }
    const fence = FENCE.exec(l);
    if (fence) {
      const close = fence[1] ?? "```";
      const body: string[] = [];
      i++;
      while (i < lines.length && !(lines[i] ?? "").trim().startsWith(close)) {
        body.push(lines[i] ?? "");
        i++;
      }
      i++; // the closing fence (or the end of an unclosed block)
      out.push({ t: "code", lang: fence[2] ?? "", text: body.join("\n") });
      continue;
    }
    const heading = HEADING.exec(l);
    if (heading) {
      out.push({
        t: "heading",
        level: (heading[1] ?? "#").length,
        children: parseInline(heading[2] ?? ""),
      });
      i++;
      continue;
    }
    if (RULE.test(l)) {
      out.push({ t: "rule" });
      i++;
      continue;
    }
    if (QUOTE.test(l)) {
      const body: string[] = [];
      while (i < lines.length && QUOTE.test(lines[i] ?? "")) {
        body.push((lines[i] ?? "").replace(QUOTE, ""));
        i++;
      }
      out.push({ t: "quote", children: parseBlocks(body.join("\n")) });
      continue;
    }
    if (ITEM.test(l)) {
      const { block, next } = parseList(lines, i);
      out.push(block);
      i = next;
      continue;
    }
    if (isTableStart(lines, i)) {
      const head = cells(l);
      const align = cells(lines[i + 1] ?? "").map(alignOf);
      i += 2;
      const rows: Inline[][][] = [];
      while (i < lines.length && !blank(lines[i] ?? "") && (lines[i] ?? "").includes("|")) {
        const row = cells(lines[i] ?? "");
        rows.push(head.map((_, c) => parseInline(row[c] ?? "")));
        i++;
      }
      out.push({ t: "table", align, head: head.map((h) => parseInline(h)), rows });
      continue;
    }
    const para: string[] = [];
    while (
      i < lines.length &&
      !blank(lines[i] ?? "") &&
      (para.length === 0 || !startsBlock(lines, i))
    ) {
      para.push((lines[i] ?? "").trim());
      i++;
    }
    out.push({ t: "paragraph", children: parseInline(para.join("\n")) });
  }
  return out;
}

const INLINE =
  /(`+)([\s\S]*?[^`])\1(?!`)|\*\*(?=\S)([\s\S]*?\S)\*\*|(?<![\w])__(?=\S)([\s\S]*?\S)__(?![\w])|~~(?=\S)([\s\S]*?\S)~~|\*(?=[^\s*])([\s\S]*?[^\s*])\*|(?<![\w])_(?=[^\s_])([\s\S]*?[^\s_])_(?![\w])|\[([^\]\n]+)\]\(\s*<?([^)\s>]+)>?\s*\)|(?<![\w/])(https?:\/\/[^\s<>()[\]`"]+)/gi;

/** Only web links are kept as links; anything else (`javascript:`, files, mail) is text. */
const SAFE_HREF = /^https?:\/\/[^\s/?#@]/i;

/** Punctuation that ends a sentence rather than a bare address: `see https://a.dev.` */
const TRAILING = /[.,;:!?'*_~]+$/;

/** Parse one run of text into inline spans. */
export function parseInline(src: string): Inline[] {
  const out: Inline[] = [];
  const text = (s: string) => {
    if (!s) return;
    const last = out.at(-1);
    if (last?.t === "text") last.text += s;
    else out.push({ t: "text", text: s });
  };
  let at = 0;
  for (const m of src.matchAll(INLINE)) {
    const start = m.index ?? 0;
    text(src.slice(at, start));
    at = start + m[0].length;
    if (m[1] !== undefined) {
      const code = m[2] ?? "";
      // `` ` a ` `` keeps one space either side only when both are there (as CommonMark does).
      out.push({ t: "code", text: /^ .* $/.test(code) && code.trim() ? code.slice(1, -1) : code });
    } else if (m[3] !== undefined || m[4] !== undefined) {
      out.push({ t: "strong", children: parseInline(m[3] ?? m[4] ?? "") });
    } else if (m[5] !== undefined) {
      out.push({ t: "del", children: parseInline(m[5]) });
    } else if (m[6] !== undefined || m[7] !== undefined) {
      out.push({ t: "em", children: parseInline(m[6] ?? m[7] ?? "") });
    } else if (m[10] !== undefined) {
      const tail = m[10].match(TRAILING)?.[0] ?? "";
      const href = m[10].slice(0, m[10].length - tail.length);
      if (SAFE_HREF.test(href))
        out.push({ t: "link", href, children: [{ t: "text", text: href }] });
      else text(href);
      text(tail);
    } else {
      const label = parseInline(m[8] ?? "");
      const href = m[9] ?? "";
      if (SAFE_HREF.test(href)) out.push({ t: "link", href, children: label });
      else text(m[0]);
    }
  }
  text(src.slice(at));
  return out;
}
