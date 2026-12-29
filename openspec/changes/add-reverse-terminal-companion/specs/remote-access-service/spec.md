## ADDED Requirements

### Requirement: Workstation Host supports Plan 9 reverse terminal projection at /mnt/term
An attached `Alan.app` client (over local socket or Iroh `aP`) MAY export an
opt-in, human-present reverse `aP` tree mounted at `/mnt/term` in the Root Agent’s
namespace. `/mnt/term` SHALL be unmounted by default, SHALL NEVER export primary-Mac
shell or credentials, SHALL enforce two-tier activation (Tier 1 read-only
selection/screen; Tier 2 per-app `/mnt/term/ui/<app>` with TCC and visible
overlay), and SHALL revoke immediately on disable, lock, 15-min idle, or
Takeover.

#### Scenario: Mode B workstation has zero access to primary Mac by default
- **WHEN** a user attaches their primary MacBook to a remote Mac Mini or Local VM Workstation without activating companion mode
- **THEN** `/mnt/term` is absent from the Root Agent's namespace and the Workstation cannot read primary-Mac clipboard, screen, or local apps

#### Scenario: Two-tier activation separates read-only inspection from per-app UI control
- **WHEN** the user enables Tier 1 read-only companion mode on their primary Mac
- **THEN** the Root Agent can read `/mnt/term/selection` and `/mnt/term/screen`, while `/mnt/term/ui/` remains unavailable
- **AND** enabling Tier 2 for one specific app exposes only `/mnt/term/ui/<app>` accompanied by a visible on-screen overlay

#### Scenario: Screen lock, idle timeout, or Takeover immediately revokes /mnt/term
- **WHEN** `/mnt/term` is active and the primary Mac locks its screen, reaches the 15-minute idle timeout, or receives the global Takeover hotkey
- **THEN** the primary Mac tears down its reverse `aP` export and the Workstation Host unmounts `/mnt/term` immediately
- **AND** any subsequent read or action on previously opened `/mnt/term` fids fails closed while background Workstation Workstreams continue unaffected

#### Scenario: Tainted Root Agent cannot mutate /mnt/term without human Yield
- **WHEN** the Root Agent has `context_tainted = true` and proposes a click or text input on `/mnt/term/ui/<app>`
- **THEN** the action pauses for explicit single-action human Yield confirmation before any primary-Mac UI event is dispatched
