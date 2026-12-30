## ADDED Requirements

### Requirement: Quartermaster `commands` packages support revision-pinned promoted `codemode` scripts
Quartermaster composable `Package` manifests (`commands` facet) SHALL support
promoted `codemode` scripts with content hashes, parameter schemas, optional
regression `examples/`, and `q.lock` pinning via the existing Package Service
with no second store. Installing or upgrading a promoted script SHALL pass
Permission-Diff gating and grant zero implicit mounts or authority.

#### Scenario: Installing a promoted `codemode` package grants no ambient mounts
- **WHEN** a user installs a Quartermaster package containing a promoted `codemode` script via `q`
- **THEN** the package revision is pinned in `q.lock` and projected into the Standard Namespace without modifying existing Host Mount grants, `allowed_mounts`, or trust posture

#### Scenario: Upgrading a promoted script surfaces changed declared capabilities via Permission-Diff
- **WHEN** a newer revision of a promoted `codemode` package declares an additional namespace or proposal capability compared to the pinned revision
- **THEN** Quartermaster surfaces the delta through its Permission-Diff gate before activating the new revision
