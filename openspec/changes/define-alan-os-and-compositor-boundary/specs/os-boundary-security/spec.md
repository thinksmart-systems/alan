## ADDED Requirements

### Requirement: Linux Layer 1 Secret Guard excludes desktop vaults, browser profiles, and XDG runtime sockets
On Linux (and cross-platform home-directory denylist construction), Layer 1
structural exclusions SHALL cover desktop keyrings and password managers,
browser profiles and cookie/cache vaults, desktop mail and messaging stores,
Flatpak and Snap user data trees, container/cloud CLI auth files, custom
absolute `XDG_*` base directories, and the canonical `$XDG_RUNTIME_DIR/alan`
endpoint directory. Excluded entries SHALL remain hidden from `readdir`,
denied on `walk`/`open`, and non-escalatable.

#### Scenario: Default home denylist blocks Linux desktop secrets without hiding dev configs
- **WHEN** a Host Mount or Workstation Read Root inspects a Linux home
  directory containing `.local/share/keyrings`, `.mozilla`,
  `.config/google-chrome`, `.config/chromium`, `.var/app`, `snap`, and
  `.config/nvim`
- **THEN** the secret vaults, browser profiles, Flatpak/Snap trees, and
  `$XDG_RUNTIME_DIR/alan` are Layer 1 excluded
- **AND** ordinary developer configuration such as `.config/nvim` remains
  unaffected

#### Scenario: Custom absolute XDG directories are excluded fail-closed
- **WHEN** `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, or
  `XDG_RUNTIME_DIR` points to an absolute directory outside `$HOME`
- **THEN** sensitive subpaths under those custom roots are appended to the
  Layer 1 read denylist while relative `XDG_*` values are ignored
