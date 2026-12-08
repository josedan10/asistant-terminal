import { Fragment, type ReactNode, useContext, useMemo, useState } from "react";
import { LinkOpenerContext } from "./links.ts";
import { type Align, type Block, type Inline, parseBlocks } from "./markdown.ts";

const ALIGN: Record<Exclude<Align, null>, string> = {
  left: "text-left",
  center: "text-center",
  right: "text-right",
};

const HEADING = ["text-base", "text-[15px]", "text-sm", "text-sm", "text-sm", "text-sm"];

/**
 * A link opens in the browser, never in Rook's own window: the click is stopped and handed to the
 * shell, which checks the address again.
 */
function Link({ href, label }: { href: string; label: Inline[] }) {
  const open = useContext(LinkOpenerContext);
  const [failed, setFailed] = useState(false);
  return (
    <a
      href={href}
      title={failed ? `Could not open ${href}` : href}
      rel="noopener noreferrer"
      onAuxClick={(e) => e.preventDefault()}
      onClick={(e) => {
        e.preventDefault();
        open(href).then(
          () => setFailed(false),
          () => setFailed(true),
        );
      }}
      className={`cursor-pointer underline underline-offset-2 hover:decoration-2 ${failed ? "text-hud-red decoration-hud-red/60" : "text-hud-cyan decoration-hud-cyan/50"}`}
    >
      <Spans spans={label} />
    </a>
  );
}

function Spans({ spans }: { spans: Inline[] }): ReactNode {
  return spans.map((s, k) => {
    switch (s.t) {
      case "text":
        // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
        return <Fragment key={k}>{s.text}</Fragment>;
      case "code":
        return (
          <code
            // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
            key={k}
            className="border border-hud-line/70 bg-black/30 px-1 font-hud text-[0.9em] text-hud-cyan"
          >
            {s.text}
          </code>
        );
      case "strong":
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
          <strong key={k} className="font-semibold text-white">
            <Spans spans={s.children} />
          </strong>
        );
      case "em":
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
          <em key={k}>
            <Spans spans={s.children} />
          </em>
        );
      case "del":
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
          <del key={k} className="text-hud-dim">
            <Spans spans={s.children} />
          </del>
        );
      case "link":
        // biome-ignore lint/suspicious/noArrayIndexKey: spans are positional and never reorder
        return <Link key={k} href={s.href} label={s.children} />;
    }
    return null;
  });
}

function Blocks({ blocks }: { blocks: Block[] }): ReactNode {
  return blocks.map((b, k) => {
    switch (b.t) {
      case "heading": {
        const Tag = `h${Math.min(b.level + 2, 6)}` as "h3";
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
          <Tag key={k} className={`font-semibold text-white ${HEADING[b.level - 1] ?? "text-sm"}`}>
            <Spans spans={b.children} />
          </Tag>
        );
      }
      case "paragraph":
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
          <p key={k} className="whitespace-pre-line">
            <Spans spans={b.children} />
          </p>
        );
      case "code":
        return (
          <pre
            // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
            key={k}
            data-lang={b.lang || undefined}
            className="overflow-x-auto border border-hud-line/70 bg-black/40 px-2 py-1.5 font-hud text-xs leading-relaxed text-hud-ice"
          >
            <code>{b.text}</code>
          </pre>
        );
      case "quote":
        return (
          <blockquote
            // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
            key={k}
            className="space-y-2 border-l-2 border-hud-line pl-3 text-hud-dim"
          >
            <Blocks blocks={b.children} />
          </blockquote>
        );
      case "list": {
        const items = b.items.map((item, n) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: items are positional and never reorder
          <li key={n} className="space-y-1 pl-1">
            <Blocks blocks={item} />
          </li>
        ));
        return b.ordered ? (
          // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
          <ol key={k} start={b.start} className="list-decimal space-y-1 pl-5 marker:text-hud-dim">
            {items}
          </ol>
        ) : (
          // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
          <ul key={k} className="list-disc space-y-1 pl-5 marker:text-hud-dim">
            {items}
          </ul>
        );
      }
      case "table":
        return (
          // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
          <div key={k} className="overflow-x-auto">
            <table className="border-collapse text-xs">
              <thead>
                <tr>
                  {b.head.map((h, c) => (
                    <th
                      // biome-ignore lint/suspicious/noArrayIndexKey: columns are positional
                      key={c}
                      className={`border border-hud-line px-2 py-1 font-semibold text-white ${ALIGN[b.align[c] ?? "left"]}`}
                    >
                      <Spans spans={h} />
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {b.rows.map((row, r) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: rows are positional
                  <tr key={r}>
                    {row.map((cell, c) => (
                      <td
                        // biome-ignore lint/suspicious/noArrayIndexKey: columns are positional
                        key={c}
                        className={`border border-hud-line px-2 py-1 align-top ${ALIGN[b.align[c] ?? "left"]}`}
                      >
                        <Spans spans={cell} />
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
      case "rule":
        // biome-ignore lint/suspicious/noArrayIndexKey: blocks are positional and never reorder
        return <hr key={k} className="border-hud-line" />;
    }
    return null;
  });
}

/** An agent's reply, formatted as the markdown it was written in. */
export function Markdown({ text, className = "" }: { text: string; className?: string }) {
  const blocks = useMemo(() => parseBlocks(text), [text]);
  return (
    <div className={`space-y-2 break-words ${className}`}>
      <Blocks blocks={blocks} />
    </div>
  );
}
