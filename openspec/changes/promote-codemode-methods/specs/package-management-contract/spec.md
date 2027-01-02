## ADDED Requirements

### Requirement: Quartermaster `commands` packages support revision-pinned promoted `codemode` scripts
Quartermaster `schema_version = 2` `Package` manifests (`commands` facet) SHALL
support promoted `codemode` TypeScript scripts (`keep_command` proposals and
async `aP` scripts) with `script_sha256`, parameter schemas, optional
`examples/`, and `q.lock` pinning via Package Service with no second store.
Installs and upgrades SHALL pass Permission-Diff gating and grant zero implicit
authority.

#### Scenario: Installing a promoted `codemode` package pins immutable bytes and grants no ambient mounts
- **WHEN** a user promotes and installs a Quartermaster package containing a verified `codemode` TypeScript script via `q`
- **THEN** Package Service pins the normalized revision (`tree_sha256`) in `q.lock` and projects the package without modifying existing Host Mount grants, `allowed_mounts`, or approval posture
- **AND** later edits to the originating project file do not alter the pinned installed revision

#### Scenario: Upgrading a promoted script surfaces changed declared capabilities via Permission-Diff
- **WHEN** a newer revision of a promoted `codemode` package declares an additional namespace or proposal capability compared to the pinned revision
- **THEN** Package Service holds runtime activation and surfaces the exact delta through its Permission-Diff gate until the operator explicitly re-approves the upgrade
