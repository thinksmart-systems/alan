## Decisions

Each stdio connection records the first MCP initialization's recognized client name. Persist only a bounded identifier, never raw text, URLs or artwork. Treat this as self-reported metadata. The Host still overrides the delegated input source at commit.

Local attachment protocol 5 advertises support for the optional `input_client` field. Earlier Hosts reject unknown fields in versioned input, so an adapter omits the hint for them. The existing `input_source` values remain unchanged on the tape. Desktop and historical inputs cannot acquire client marks from the current connection.

Use the same attribution for queued input, steering, stored dialogue and the desktop transcript. Alan renders local monochrome paths beside readable text. Unknown or absent client identifiers fall back to the external label.
