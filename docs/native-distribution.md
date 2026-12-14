# Native distribution for Alan

The [standalone CLI specification](../openspec/specs/standalone-cli-distribution/spec.md#requirement-thinksmart-systems-native-distribution-v1)
defines Alan’s ThinkSmart Systems v1 release metadata and acceptance criteria.

The stable endpoint serves `latest.json`. The rolling beta serves `beta.json`.
The [installer](../scripts/install.sh) reads these feeds with system tools.
The installed CLI uses its native updater. Historical installers and release
metadata can differ from current builds.

Run `bash scripts/test-remote-installer.sh` to exercise the bootstrap with local
fixtures. See the [installation guide](../README.md) for public commands.
