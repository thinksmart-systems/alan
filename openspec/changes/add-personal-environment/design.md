> **Deferred.** See [scope and conditions](proposal.md) before taking up this work.

## Decisions

Keep an atomic, versioned last-environment preference with stable references and layout only. Restore the shell without attaching to arbitrary terminal sessions. Personal work starts lazily with a bounded Host. Project-bound work stays with its own Root. Quick Chat remains ephemeral. Expose the provenance and audience of personal preferences, installed tools and explicitly shared knowledge. Project recall, proposals and private summaries stay project-local.

Use one Quick Open (⌘K) from the compact Dock, keyboard or macOS status item. Rank exact paths, commands and work names before fuzzy titles and optional intent. Show project, state and owner to disambiguate. The status item offers desktop, Quick Open, activity and decision counts, settings and Quit. Dock reopen restores the desktop. Closing the last window leaves managed work running. Explicit Quit follows phase 1 including all managed peers.

## Failures and limits

Project A can ask B for an answer through an authorized exchange. The shell transports a bounded descriptor to B and a correlated result back. Neither boot mounts the other by default. If either owner is unavailable, preserve pending status or refuse. For genuinely joint access, request an explicit combined namespace with independently approved mounts and revocation. No permanent supervisor or background process after Quit.
