## Decisions

1. Use the existing `CommandIsolation` from the trusted runner. Keep Kernel
   storage opaque. Project the same observation into the corresponding rollout
   event before command identity is lost. Looking up the parent's latest
   observation at replay time would attribute concurrent commands incorrectly.
2. Keep native tool selection, workspace backing and execution isolation
   independent. Share proven syntax facts across consumers where their rules
   coincide. Policy, observation and mount checks retain separate decisions.
3. Separate Git administration from materializing bytes. Prefer native cloning
   for eligible contents even with a linked checkout. Preserve the original
   baseline for patch review. Any savings from sharing an immutable baseline
   must survive parent retirement and interrupted delivery.
4. Keep the private build tree on a POSIX volume. Reserve Guest FUSE for scoped
   aP views. A writable test fixture gives no production write authority.

## Related work

`align-host-file-access` owns Host projection and Seatbelt repairs.
`add-local-vm-workstation-and-browser` owns persistent placement and disk
lifecycle. `define-alan-os-and-compositor-boundary` owns the OS image base.
Compare the [search measurements](search-evidence.md) with matching inputs
from the archived `evolve-alan-development` trial. Daily development qualification and Stable promotion remain separate.
