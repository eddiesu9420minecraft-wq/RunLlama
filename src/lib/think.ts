/**
 * Separates a model's reasoning from its answer.
 *
 * llama-server usually sends reasoning in `reasoning_content` already. Some
 * models or templates put it inline instead:
 *   - `<think>reasoning</think>answer`
 *   - `reasoning</think>answer` (the template opened the tag in the prompt)
 * While streaming, a tag can also arrive in pieces (`<th` + `ink>`).
 * The function is pure and is re-run on the accumulated text, so a late
 * `</think>` re-classifies everything before it.
 */
export interface ThinkSplit { content: string; reasoning: string; thinkingOpen: boolean }

const OPEN = "<think>";
const CLOSE = "</think>";

/** Length of the longest suffix of `s` that is a proper prefix of `tag` (a tag still arriving). */
function partialTagSuffix(s: string, tag: string): number {
  for (let n = Math.min(tag.length - 1, s.length); n > 0; n--) {
    if (tag.startsWith(s.slice(s.length - n))) return n;
  }
  return 0;
}

export function splitThink(content: string, reasoning: string, streaming = false): ThinkSplit {
  const join = (a: string, b: string) => (a && b ? a + "\n" + b : a || b);
  const lead = content.trimStart();

  // An opening tag still arriving: show nothing yet rather than "<th".
  if (streaming && lead.length > 0 && lead.length < OPEN.length && OPEN.startsWith(lead)) {
    return { content: "", reasoning, thinkingOpen: true };
  }

  if (lead.startsWith(OPEN)) {
    const body = lead.slice(OPEN.length);
    const end = body.indexOf(CLOSE);
    if (end === -1) {
      const cut = streaming ? partialTagSuffix(body, CLOSE) : 0;
      return { content: "", reasoning: join(reasoning, body.slice(0, body.length - cut).trim()), thinkingOpen: true };
    }
    return { content: body.slice(end + CLOSE.length).trimStart(), reasoning: join(reasoning, body.slice(0, end).trim()), thinkingOpen: false };
  }

  // A closing tag without an opening one, before any code block: the template
  // opened <think> in the prompt. Only applied when the server did not
  // separate reasoning itself, so answers that merely mention the tag are kept.
  if (!reasoning) {
    const end = content.indexOf(CLOSE);
    const fence = content.indexOf("```");
    if (end !== -1 && (fence === -1 || end < fence) && !content.slice(0, end).includes(OPEN)) {
      return { content: content.slice(end + CLOSE.length).trimStart(), reasoning: content.slice(0, end).trim(), thinkingOpen: false };
    }
  }

  // Hide a closing tag still arriving at the very end of the stream.
  if (streaming && !reasoning) {
    const cut = partialTagSuffix(content, CLOSE);
    if (cut > 1) return { content: content.slice(0, content.length - cut), reasoning, thinkingOpen: false };
  }
  return { content, reasoning, thinkingOpen: false };
}
