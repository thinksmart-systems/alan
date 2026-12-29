## Why

A question about a view belongs to the conversation chosen in the review
dialog. In a writable root conversation the automatic handoff could copy
a frozen passage, or an assistant's repetition of it, into a later Agent's
bootstrap. A read-only child test alone missed this.

## What Changes

- Detect reviewed observations on the existing user message path, including
  older individual captures. Preserve the restriction across recovery.
- Skip automatic shared memory projection for the rest of the affected
  conversation, including turns after the attachment has left the active tail.
- Preserve explicit tools, ordinary independent conversations and authorized
  history. Do not erase or rewrite earlier memories.

## Impact

The runtime owns this boundary. No extra read grant, provider capability or
GUI-only filter. The tradeoff is that automatic continuity from later ordinary
turns in that conversation also pauses until a fresh start. Matching a pasted
example of a complete observation can conservatively pause it too.
