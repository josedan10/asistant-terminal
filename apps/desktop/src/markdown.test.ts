import { describe, expect, it } from "vitest";
import { parseBlocks, parseInline } from "./markdown.ts";

describe("parseInline", () => {
  it("reads code, bold, italic, struck text and links", () => {
    expect(
      parseInline("run `just test` **now**, *please* ~~not~~ [docs](https://x.dev/a)"),
    ).toEqual([
      { t: "text", text: "run " },
      { t: "code", text: "just test" },
      { t: "text", text: " " },
      { t: "strong", children: [{ t: "text", text: "now" }] },
      { t: "text", text: ", " },
      { t: "em", children: [{ t: "text", text: "please" }] },
      { t: "text", text: " " },
      { t: "del", children: [{ t: "text", text: "not" }] },
      { t: "text", text: " " },
      { t: "link", href: "https://x.dev/a", children: [{ t: "text", text: "docs" }] },
    ]);
  });

  it("leaves markup inside code alone and nests emphasis", () => {
    expect(parseInline("`**a**`")).toEqual([{ t: "code", text: "**a**" }]);
    expect(parseInline("**a *b* c**")[0]).toEqual({
      t: "strong",
      children: [
        { t: "text", text: "a " },
        { t: "em", children: [{ t: "text", text: "b" }] },
        { t: "text", text: " c" },
      ],
    });
  });

  it("keeps snake_case words, lone stars and unsafe links as text", () => {
    expect(parseInline("tool_display_name")).toEqual([{ t: "text", text: "tool_display_name" }]);
    expect(parseInline("2 * 3 * 4")).toEqual([{ t: "text", text: "2 * 3 * 4" }]);
    expect(parseInline("[x](javascript:alert(1))")).toEqual([
      { t: "text", text: "[x](javascript:alert(1))" },
    ]);
  });

  it("turns a bare web address into a link, without the sentence's punctuation", () => {
    const link = (href: string) => ({ t: "link", href, children: [{ t: "text", text: href }] });
    expect(
      parseInline("See https://docs.rs/serde_json/latest, then (http://localhost:5173)."),
    ).toEqual([
      { t: "text", text: "See " },
      link("https://docs.rs/serde_json/latest"),
      { t: "text", text: ", then (" },
      link("http://localhost:5173"),
      { t: "text", text: ")." },
    ]);
    expect(parseInline("`https://in.code`")).toEqual([{ t: "code", text: "https://in.code" }]);
    expect(parseInline("[docs](https://a.dev) https://")).toEqual([
      { t: "link", href: "https://a.dev", children: [{ t: "text", text: "docs" }] },
      { t: "text", text: " https://" },
    ]);
  });

  it("keeps mail and file links as text", () => {
    expect(parseInline("[me](mailto:a@b.c)")).toEqual([{ t: "text", text: "[me](mailto:a@b.c)" }]);
    expect(parseInline("[f](file:///etc/hosts)")).toEqual([
      { t: "text", text: "[f](file:///etc/hosts)" },
    ]);
  });

  it("never turns raw HTML into markup", () => {
    expect(parseInline("<img src=x onerror=alert(1)>")).toEqual([
      { t: "text", text: "<img src=x onerror=alert(1)>" },
    ]);
  });
});

describe("parseBlocks", () => {
  it("splits headings, paragraphs, rules and fenced code", () => {
    const blocks = parseBlocks(
      "# Title\n\nline one\nline two\n\n---\n```rust\nfn a() {}\n\n// x\n```",
    );
    expect(blocks.map((b) => b.t)).toEqual(["heading", "paragraph", "rule", "code"]);
    expect(blocks[0]).toMatchObject({ level: 1 });
    expect(blocks[1]).toEqual({
      t: "paragraph",
      children: [{ t: "text", text: "line one\nline two" }],
    });
    expect(blocks[3]).toEqual({ t: "code", lang: "rust", text: "fn a() {}\n\n// x" });
  });

  it("keeps an unclosed fence as code to the end", () => {
    expect(parseBlocks("```\nstill typing")).toEqual([
      { t: "code", lang: "", text: "still typing" },
    ]);
  });

  it("reads ordered and nested lists", () => {
    const [list] = parseBlocks("3. first\n4. second\n   - inner\n   - more\n\nafter");
    expect(list).toMatchObject({ t: "list", ordered: true, start: 3 });
    if (list?.t !== "list") throw new Error("not a list");
    expect(list.items).toHaveLength(2);
    expect(list.items[1]?.map((b) => b.t)).toEqual(["paragraph", "list"]);
    expect(parseBlocks("- a\n- b\n\nafter").map((b) => b.t)).toEqual(["list", "paragraph"]);
  });

  it("reads a paragraph that runs straight into a list", () => {
    expect(parseBlocks("Changes:\n- one\n- two").map((b) => b.t)).toEqual(["paragraph", "list"]);
  });

  it("reads quotes and tables with alignment", () => {
    const [quote, table] = parseBlocks(
      "> note\n> **more**\n\n| File | Lines |\n|:-----|------:|\n| `a.rs` | 12 |\n| b \\| c | 3 |",
    );
    expect(quote).toMatchObject({ t: "quote", children: [{ t: "paragraph" }] });
    expect(table).toMatchObject({ t: "table", align: ["left", "right"] });
    if (table?.t !== "table") throw new Error("not a table");
    expect(table.rows).toHaveLength(2);
    expect(table.rows[0]?.[0]).toEqual([{ t: "code", text: "a.rs" }]);
    expect(table.rows[1]?.[0]).toEqual([{ t: "text", text: "b | c" }]);
  });

  it("does not take a pipe in prose for a table", () => {
    expect(parseBlocks("a | b\nnext").map((b) => b.t)).toEqual(["paragraph"]);
  });
});
