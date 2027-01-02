# Host access and search evidence for #1824

## #1828 projections

The Host owns path resolution and grant narrowing. The default home, its canonical spelling and explicit home access share the same restricted view. Explicit independent child roots retain their own policy. Local and reverse mounts use the same projection. Working-directory checks happen before backend selection. Catalog refresh is shared for one live root identity and generation. Replaced roots cannot publish stale discoveries. Targeted tests at `93f13a1cb` passed 70/70 selected cases, with 729 filtered.

## #1829 macOS

At `789f53160` all 24 selected tests ran, including the new OS controls. A reachable loopback listener accepted the explicitly permitted control. The restricted child launched, reported an OS permission error, exited as expected and made no additional connection. A normal directory was removable. The protected directory retained its identity. Existing repositories supported add, commit, status and show. An independent Git directory with an empty template initialized successfully.

Plain in-place init in an empty sandboxed project was denied both at `58bdf34b9` and in this revision. The host control succeeded. The existing policy protects new metadata as well as previously written metadata, including configuration and hooks. This change grants no new initialization authority. See the corrected acceptance criterion in [#1829](https://github.com/thinksmart-systems/alan/issues/1829).

## #1830 metadata and directory pages

`HostDirFs` obtains Qid and length from the resolved entry. Directory length is zero. A listing is created on demand per open. Its own size limit includes name storage. Rustix iteration propagates errors, including after a valid prefix. Enumeration and save preparation run outside the shared fid lock. Completion checks the original handle or publication identity. Open directory snapshots share the connection budget after #1835.

The NFS bridge probes dynamic zero-length regular files only. Directory READDIR consumes the listing, and directory attributes do not use the probe. The GUI and iOS consumers use Shell listings. Shell and SDK list via reads through EOF, and bounded file-range reads reject directories. Search and directory tools paginate. Check the NFS, SDK, tool and Shell regressions when changing the convention. At `a6e5a96b7` the Host suite passed 53/53 and a second selected consumer suite passed 35/35 with 523 filtered.

Each debug sample calls stat 101 times after walking and opening the directory. The same two directories contain zero and 2,000 entries. The entire encoded nonempty listing remained 23,999 bytes. These are component medians on one macOS arm64 machine, in execution order.

| Revision | Empty stat µs | Large stat µs | Large p95 µs | Large stat length |
| --- | ---: | ---: | ---: | ---: |
| 39c180733 | 48.21 | 2147.50 | 11493.38 | 23999 |
| a6e5a96b7 | 15.13 | 16.25 | 55.79 | 0 |
| a6e5a96b7 | 15.46 | 15.17 | 19.75 | 0 |
| 39c180733 | 49.04 | 2248.04 | 31934.83 | 23999 |

## #1833 read-only NFS

At `08f01a7a0` all 14 selected module tests passed, including a temporary macOS system mount using imported and exported aP. No private mount or socket remained. The local transport uses a private directory (0700), socket (0600), kernel-provided identity and a read-only export. Mount negotiation permits the kernel handshake. Data RPCs require the owner. Missing capability is reported as unavailable. There is no TCP fallback.

The suite distinguishes a zero-length directory, a dynamic file, a known-length short read, overflow, timeout, shutdown and EOF. A long connection ran 128 rounds of two requests, returning to the root fid after each round. Two blocked reads yielded two discards on shutdown. Cleanup checks the mounted source, owner, type, target and read-only status. A hard crash with unconfirmed ownership may require operator cleanup. Forced system crashes, other user accounts and other macOS versions were not tested.

## #1837 exclusive edits

At `a5643a682` the HostFS and EditFS suites passed 47 and 13 cases. The selected file and namespace tools passed 26 unit and 11 integration cases. The two namespace edit cases ran 25 additional rounds. A separate linked fixture checked that invalid UTF-8 was observed without changing the file, a valid edit retained mode 0751, and oversized expansion left neither a temporary file nor a held lease. The fixture passed both cases. The later `0b07b4cf1` change also rejects a short snapshot with known nonzero length. Its four selected cases passed in each of the default and Code Mode configurations.

A paired run checked successful edits preserving mode 0751, failure to match, duplicate matches, invalid UTF-8 and oversized replacements without leaving a staged file or an exclusive lease. An 8 MiB plus one input exposed a difference. Namespace rejected before reading. Native read through the byte limit. At `08eb2e716` the native path checks the original leased inode length and still enforces the read bound for unknown lengths and subsequent growth. Both direct module tests passed. The known-oversize fixture kept the file offset at zero.

The namespace adapter acquires a lease on the replacement target and observes the original over a separate read handle. Buffered command nodes keep command semantics. Host and native replacement check the observed file before publication. A writer outside the protocol can still race the final filesystem operation. These checks do not supply a global compare-and-swap.

## #1838 grants and leases

At `b2ca3e128` 17/17 selected tests passed, including two real CLI tests with temporary Hosts, plus an independently relinked goal CLI test. They cover both default and explicit runtime directories, online, offline, timeout, disconnect and retry. A separate grant for the same directory, a second Host and unrelated work survived. Tests also exercised eight concurrent updates, restricted permissions, malformed saved state, rename failure, recovery, derived JIT leases and process group shutdown. Paused IO checks showed no late successful publication or stale read after revocation. No power-loss or Linux process group qualification was performed.
