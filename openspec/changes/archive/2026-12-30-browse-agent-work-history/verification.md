# Desktop and Tape delivery evidence

Operated runtime: local macOS 27.3 arm64.

| User path | Merged changes | Observed behavior |
| --- | --- | --- |
| Open concurrent work | #1620–#1624, #1670 | A single Monitor and a readable conversation share the initial viewport. Manual sizing takes precedence. |
| Follow a message | #1674, #1742 | Repeated prompts link by record identity. Returning to Chat keeps the unsent draft. Checkpoint review excludes inputs already rolled back. |
| Switch while work continues | #1685, #1690, #1698, #1717, #1719 | Root and child continue updating. Reopening the child reuses its editor. Two unbound tiles in one environment retain independent input. |
| Compare without changing sender | #1728 | In Alan Dev with an isolated test Host, two frozen excerpts from a child were reviewed and inserted into the Root draft without sending. |
| Read beyond the live buffer | #1735 | The retained range test covers 421 messages, split UTF-8, 55 receipts and new activity during navigation. Incomplete reads are distinguished from empty results. |
| Revisit an assignment | #1739 | In a mounted panel both arrival orders for dispatches and receipts produced the correct links. Retiring a child removed the live link. |

## Verification boundaries

At `1776d9813` (#1742, merged as `041b195a1`), 572 GUI tests passed and 4 were skipped in the change-aware run. All six journeys passed in `just e2e`, including all ten product stages on macOS with scripted responses. These runs do not measure paid model behavior.

The final heads had completed Codex review and no outstanding review threads. Several merges used the approved exception for unassigned macOS jobs. Some jobs subsequently expired. The project decision path that failed after #1717 was addressed in the following desktop changes and verified in the integrated run. Later macOS product checks passed for #1728 and #1735.
