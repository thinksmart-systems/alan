// Only the outbound copy is redacted. Never mask credentials before checking.
import assert from "node:assert/strict";
export const RELAY_TIMEOUT = 210;
const markers = [
  "/Users/",
  "/private/",
  "/var/folders/",
  "/tmp/",
  "inspect rollout /",
  "Application Support/Alan",
];
const local = (s) => typeof s === "string" && markers.some((x) => s.includes(x));
export function projectRequest(data, ...credentials) {
  const raw = JSON.stringify(data);
  assert(!credentials.some((k) => k && raw.includes(k)), "credential in request");
  if (!local(raw)) return [data, 0];
  const copy = JSON.parse(raw);
  let count = 0;
  for (const m of copy.messages) {
    if (m.role === "tool" && typeof m.content === "string") {
      const literal = 'Path.home() / "Library/Application Support/Alan"';
      for (const token of [literal, JSON.stringify(literal).slice(1, -1)]) {
        count += m.content.split(token).length - 1;
        m.content = m.content.replaceAll(token, "<application-directory>");
      }
    }
    if (m.role !== "assistant") continue;
    for (const k of ["content", "reasoning_content", "reasoning"])
      if (local(m[k])) {
        m[k] = "[local reference omitted]";
        count++;
      }
    for (const call of m.tool_calls ?? [])
      if (local(call.function?.arguments)) {
        call.function.arguments = "{}";
        count++;
      }
  }
  assert(!local(JSON.stringify(copy)), "unsafe projection");
  return [copy, count];
}
