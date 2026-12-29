## Why

The Monitor sorts Agents across Hosts. A user returning to one project needs to separate requests for a reply from unverified outcomes, running work and unread workflow reports.

## What Changes

Show an expandable summary within the existing Monitor for an explicitly bound local project. Use the existing snapshots, request review, original Inbox reports and row order. Preserve the Why and Pick comparison.

Keep the Host's optional project key on the existing scoped Workstream record. Match both key and directory when selecting a live project Agent so rebinding the directory cannot transfer prior requests or drafts to the new project.

## Impact

Updates `file-tree-native-alan-gui`. The 264-point native Monitor test uses local observations and a project Inbox fixture. No model or new background read is required. The list and filters keep their global scope. A missing peer observation leaves outcome coverage partial.
