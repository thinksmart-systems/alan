## ADDED Requirements

### Requirement: Memory Stores maintain a navigable topic index alongside BM25 recall
Consolidated Memory Stores SHALL maintain a root `_index.md` catalog listing linked `topics/<slug>.md` pages (`[[slug]] — summary`) so prompt bootstrap stays compact while deeper subject pages remain discoverable via both index navigation and `alan-memfs` BM25 + CJK recall.

#### Scenario: Topic pages grow beyond top-level bootstrap budget
- **WHEN** dreaming consolidates multiple domain facts into `topics/<slug>.md` pages with `[[other-slug]]` cross-links
- **THEN** `_index.md` lists each active topic page in one concise line grouped by domain
- **AND** prompt bootstrap injects the bounded `_index.md` navigation map without bloating top-level context with full topic bodies

#### Scenario: Recall hit preserves cross-links for follow-up reads
- **WHEN** `memory_recall` or `alan-memfs` `recall/<query>` matches a `topics/<slug>.md` file containing `[[other-slug]]` links
- **THEN** the returned secret-scrubbed excerpt preserves the link identifiers so the Agent Process can read linked pages on demand

### Requirement: Daily morning brief aligns memory changes without routine noise
Routine consolidation passes SHALL stay silent. At most once per local day, on the user's first Alan session on or after a configurable local morning time (defaulting to `09:00` in the user's local timezone), Alan SHALL surface one concise plain-language alignment brief summarizing substantive memory updates and unresolved `CONFLICT:` items since the previous brief, and SHALL remain silent when nothing substantive changed.

#### Scenario: First session after morning brief time with new consolidated updates
- **WHEN** the user starts Alan on or after the configured local `memory.brief_time` (default `09:00` local time) and substantive dream commits or `CONFLICT:` items occurred since `last_brief_local_date`
- **THEN** Alan displays one concise plain-language alignment brief (key updates/corrections and any conflicts to confirm) and marks the current local date as briefed so it does not repeat that day
- **AND** the user may ignore it or correct items naturally in conversation without running memory CLI commands

#### Scenario: Morning brief stays silent when no substantive changes occurred
- **WHEN** the user starts Alan on or after `memory.brief_time` and no substantive memory updates or conflicts were recorded since the previous brief
- **THEN** Alan displays no memory brief and adds no routine digest noise

#### Scenario: User disables brief or rolls back a consolidated change
- **WHEN** the user sets `memory.brief_time` to `"off"` or invokes `alan memory revert` after a dream commit
- **THEN** morning briefs are suppressed when disabled, and every dream commit remains inspectable and reversible through `.revisions/` snapshots and `alan memory revert`
