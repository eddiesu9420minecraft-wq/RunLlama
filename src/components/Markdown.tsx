import { memo, useState, type ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import rehypeHighlight from "rehype-highlight";
import { Check, Copy } from "lucide-react";
import { api } from "../lib/api";

function textOf(node: ReactNode): string {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (typeof node === "object" && "props" in node) return textOf((node as { props: { children?: ReactNode } }).props.children);
  return "";
}

function Pre({ children }: { children?: ReactNode }) {
  const [copied, setCopied] = useState(false);
  const child = Array.isArray(children) ? children[0] : children;
  const cls: string = (child as { props?: { className?: string } })?.props?.className ?? "";
  const lang = /language-([\w+-]+)/.exec(cls)?.[1] ?? "";
  return (
    <pre>
      <div className="pre-head">
        <span>{lang}</span>
        <button className="btn ghost sm icon" onClick={() => {
          void api.clipboardWriteText(textOf(children).replace(/\n$/, ""));
          setCopied(true);
          window.setTimeout(() => setCopied(false), 1200);
        }}>{copied ? <Check size={13} /> : <Copy size={13} />}</button>
      </div>
      {children}
    </pre>
  );
}

/** Models write LaTeX with \( \) and \[ \]; remark-math expects $ and $$. Code spans are left alone. */
function normalizeMath(src: string): string {
  const parts = src.split(/(```[\s\S]*?(?:```|$)|`[^`\n]*`)/g);
  return parts.map((part, i) => {
    if (i % 2 === 1) return part;
    return part
      .replace(/\\\[([\s\S]+?)\\\]/g, (_, m) => `\n$$\n${m.trim()}\n$$\n`)
      .replace(/\\\(([\s\S]+?)\\\)/g, (_, m) => `$${m.trim()}$`);
  }).join("");
}

function MarkdownImpl({ text }: { text: string }) {
  return (
    <div className="md selectable">
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[[rehypeKatex, { throwOnError: false, strict: false }], [rehypeHighlight, { detect: false, ignoreMissing: true }]]}
        components={{
          pre: Pre as never,
          // Links in model output are shown but never navigate the app window.
          a: ({ children, href }) => <a href={href} onClick={(e) => e.preventDefault()} title={href}>{children}</a>,
          // Remote images would be a network request the user did not ask for.
          img: ({ alt, src }) => (typeof src === "string" && src.startsWith("data:") ? <img alt={alt ?? ""} src={src} /> : <span className="faint">[image: {alt || src}]</span>),
        }}
      >
        {normalizeMath(text)}
      </ReactMarkdown>
    </div>
  );
}

export default memo(MarkdownImpl);
