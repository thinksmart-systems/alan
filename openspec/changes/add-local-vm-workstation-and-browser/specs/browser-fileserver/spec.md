## ADDED Requirements

### Requirement: Workstation browser exposes an isolated persistent Chromium profile over aP
Alan SHALL provide a `browser-fileserver` (`/srv/browser`, mounted at
`/mnt/browser`) exposing a Workstation-owned, isolated persistent Chromium
profile over `aP` (`status`, commit-on-clunk `ctl`,
`tabs/<id>/{meta.json,url,snapshot.txt,screenshot.png,act,events}`, and
`downloads/`). It SHALL NOT read primary-Mac browser cookie or credential stores
under `~/Library/` and SHALL support live human window takeover for login, MFA,
CAPTCHAs, and payments without exposing user credentials to the model.

#### Scenario: Agent navigates and inspects a webpage in the isolated Workstation browser
- **WHEN** `Personal` Root or an authorized Workstream opens a URL via `/mnt/browser/ctl` and reads `tabs/<id>/snapshot.txt`
- **THEN** the isolated Chromium profile renders the page and returns structured DOM/accessibility references without touching the user's primary browser profile

#### Scenario: Login, CAPTCHA, or payment triggers human takeover without credential leakage
- **WHEN** a browser workflow reaches an authentication, MFA, CAPTCHA, or payment step
- **THEN** `/mnt/browser` pauses with a takeover Yield and opens the live browser viewport for direct human completion
- **AND** entered passwords or payment details are never written into AgentFS, Tape, or rollout records

### Requirement: Opt-in primary browser bridge stays scoped and taint-gated
`/mnt/browser` MAY support an explicitly user-authorized opt-in bridge to the
user's primary browser over a controlled extension or relay protocol (never raw
cookie-database reads), restricted to approved tabs or domains with a visible
active indicator. Ingesting any web content via `/mnt/browser` SHALL set
`context_tainted = true`, gating external form submissions, public posts,
account changes, and bridged-tab mutations behind explicit human Yield
confirmation.

#### Scenario: Primary browser bridge is disabled by default and scoped when enabled
- **WHEN** `/mnt/browser` starts with default settings
- **THEN** only the isolated Workstation Chromium profile is reachable and primary browser tabs are inaccessible
- **AND** after the user explicitly enables the primary browser bridge for one domain, only tabs matching that domain are exposed while a visible indicator remains active

#### Scenario: Web content taints context and gates form submission
- **WHEN** an Agent reads page content from `/mnt/browser/tabs/<id>/snapshot.txt` and then attempts to submit an external web form or publish a post
- **THEN** the Agent's context is marked `context_tainted = true`
- **AND** the submission pauses for explicit human Yield confirmation before clicking submit
