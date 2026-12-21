## Why

A new user should be able to choose an AI account in a dedicated Welcome app on first launch and start work without guessing which models their account can use. Published model lists age quickly and an account may restrict access.

## What Changes

- Use the desktop tile lifecycle for Welcome. Leave the Agent composer out of setup and keep other account methods in Settings.
- Discover current models through the existing account client. Suggest a ChatGPT candidate or a sole candidate. Let the user choose among multiple OpenRouter models.
- Persist only a confirmed default role. Preserve drafts and explicit defaults across catalog refreshes.

## Impact

- Affected specs: file-tree-native-alan-gui
- Affected code: Alan GUI, CLI account and login commands, OS Host and provider catalogs.
