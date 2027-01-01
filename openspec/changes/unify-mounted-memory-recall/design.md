# Attach recall to the existing Store

Compose the document tree and its read-only `recall` subtree inside the Store transport.
`boot::open_memory_store` serves Root and independent durable sessions. Descriptor projection
then carries the same query into delegated children and scoped automation. Keep volatile
sessions private. Reserve the synthetic name without overwriting existing backing documents.

Local Entry's `LocalMemoryMultiDomainFs` projects each visible domain with that same query.
For an aggregate search, take the reconciled visible domain set once and rank across it with
`search_memory_domains` and an explicit `DomainRecallScope`. Never derive scope from query text.
Use the Store search implementation behind `alan memory list --query` even when the CLI is
offline. The GUI requests one query file and opens a selected document by its returned identity.

Perform bounded disk work off the async executor. Pin the encoded result at open so stat on the
open fid reports its byte length for `Shell::read_range_bounded`. Invalidate on loss of authority
and release on clunk. Keep query state local to that fid. No model call or persistent index is needed.

Accept at most 1,024 UTF-8 bytes per trimmed query. Keep the Store's 256 candidate files per
domain and the CLI's 50 hits. Limit each explicit scan across domains to 32,768 directory
entries and 64 MiB of candidate file sizes at discovery. Reject a larger scan before ranking.
Excerpts retain the existing 1,200-character limit. A complete array must fit the Memory
tile's 256 KiB read limit. Return an error if the array cannot fit, never a partial JSON page.
