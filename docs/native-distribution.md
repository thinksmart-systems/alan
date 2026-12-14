# ThinkSmart Systems native distribution v1

This contract covers installing prebuilt releases, checking for a newer
version, switching supported channels, applying an update and recovering
from a failed installation. No step on a user's machine may require or
probe Python, Node.js, jq, Cargo or a package manager. Build hosts and
test harnesses may use development tools. A system shell can bootstrap
the native product. Existing installations use their native updater or
a signed replacement disk image.

## Release metadata

Each channel identifies the product, version and platform payload. JSON
uses `schema_version` (integer `1`), `product` (lowercase slug), `channel`,
`version` (without a leading `v`) and `targets` keyed by Rust target triple.
Each target has an HTTPS `url` and a lowercase 64-digit `sha256`. Publish
`signed` and `notarized` as booleans for macOS. An optional `size` counts
bytes. Extra fields must not change the meaning of the required fields.
A checksum verifies bytes against trusted metadata. It cannot establish
publisher identity by itself.

| Product | Discovery | Apply |
| --- | --- | --- |
| Alan | stable `latest.json`, rolling `beta.json`, optional `apps` targets | Native CLI or desktop updater |
| M3 | `latest.json` on the stable release or beta tag | Native updater for the bundle and CLI |
| Cadio | stable `latest.json` or `beta.json`, versioned archive URL | Same native installer for bootstrap and updates |
| Slowpage | `distribution.json` on the selected release | Manual signed DMG replacement only |

Channel selection is explicit. Preserve existing feed names and legacy
receipts for installed clients. A manual catalog cannot enable automatic
updates or substitute for a signed updater feed. Historical versioned
prereleases may carry a separate prerelease channel.

## Acceptance

- Verify the downloaded target, digest and applicable platform signatures
  before activating new code. Check the installed version before and after
  an upgrade. Refuse mismatched or corrupt releases.
- Exercise install and update in a disposable home with interpreter traps.
  Check CLI ownership, app placement, channel selection and user documents.
  Inject a failure and confirm the last working installation is usable.
- For manual DMGs, check the final executable and its dependencies, the
  image checksum, notarization and the mounted app. Keep automatic updates
  disabled until a dedicated signing policy and keys are approved.
- Validate that public links resolve to the intended release after promotion.
  Track legacy packages separately. A new website cannot replace an updater
  embedded in an already downloaded application.
