import type { ReactNode } from "react";
import { ChevronRight, Info } from "lucide-react";

/** A small (i) that shows `text` as a tooltip. For explanations that used to sit on the page. */
export function InfoTip({ text }: { text: string }) {
  if (!text) return null;
  return <span className="info-tip" tabIndex={0} title={text} aria-label={text}><Info size={13} /></span>;
}

/** A section that starts folded. */
export function Fold({ title, children, open }: { title: ReactNode; children: ReactNode; open?: boolean }) {
  return (
    <details className="fold" open={open}>
      <summary><ChevronRight size={13} />{title}</summary>
      <div className="fold-body">{children}</div>
    </details>
  );
}
