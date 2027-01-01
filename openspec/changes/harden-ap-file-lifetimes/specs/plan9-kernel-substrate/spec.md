## MODIFIED Requirements

### Requirement: Document write entry points commit on clunk
A document MAY span writes. The owner SHALL publish only a complete, valid document on explicit `Clunk` of the writing fid. This framing covers llmfs data, routefs send, /proc/clone, Agent responses and input, and every other document writer. Any failed document write SHALL permanently prevent publication on that fid.

#### Scenario: A multi-write document is committed
- **WHEN** a caller writes a document in several chunks and clunks the fid
- **THEN** a valid document takes effect once at clunk
- **AND** malformed or truncated input returns a commit error and starts no interaction

#### Scenario: A valid prefix precedes a rejected chunk
- **WHEN** a write fails after an independently valid prefix
- **THEN** further writes and clunk cannot publish the prefix or any replacement on that fid
- **AND** the write error remains observable and release frees private reservations

#### Scenario: Empty input is intentional
- **WHEN** the caller explicitly writes zero bytes and clunks
- **THEN** the owner applies its empty-document rules while an untouched fid publishes nothing

### Requirement: Streams are byte/offset file kinds
The Kernel SHALL expose streams as named, offset-readable bytes. Consumers interpret record formats. Producers SHALL define retention, keep absolute offsets and explicitly finish finite streams. Readers SHALL be able to tail and resume independently within retained history.

#### Scenario: A process emits output
- **WHEN** a Process emits text, reasoning or lifecycle records
- **THEN** a reader can replay retained output by byte offset, including from zero while the start is retained
- **AND** an expired offset yields an explicit gap without silently restarting or returning EOF

#### Scenario: A producer finishes
- **WHEN** a positive-length read waits at the live end of an empty or active stream
- **THEN** it blocks until data, completion, cancellation or loss of access
- **AND** producer completion wakes readers, who drain final bytes before EOF

## ADDED Requirements

### Requirement: Release without publication
aP SHALL support `Discard(fid)` to consume a fid without committing. Every intermediary SHALL preserve this distinction. MountFs teardown and abandoned client operations SHALL discard their outstanding, uncommitted fids.

#### Scenario: A writer abandons valid data
- **WHEN** an owner discards a fid containing a valid buffered document
- **THEN** it releases the buffer, pending names, private clone reservations and writer lease without publication
- **AND** prior immediate effects remain visible

### Requirement: Fid ownership survives cancellation and reuse
Only the matching reservation SHALL complete a walk or create. A fid SHALL open at most once. Each file SHALL enforce supported access through open and use, including write intent, exclusive leases and execution policy.

#### Scenario: Completion races with reuse
- **WHEN** a cancelled allocation finishes after the number is reused
- **THEN** it releases only its own backing resources and cannot replace or release the new fid

#### Scenario: Access passes through a proxy
- **WHEN** a client opens a clone twice, requests write access to a read-only file or requests an unsupported exclusive mode
- **THEN** the rejected open cannot allocate another Process or fall back to an ordinary write

#### Scenario: Remove ends a file operation
- **WHEN** a client requests removal through a view
- **THEN** success consumes the fid without publishing pending writes
- **AND** on failure the caller retains a releasable fid or the view cleans up the backing fid it consumed

### Requirement: Process observation preserves ordered evidence
Process owners SHALL serialize replay and live delivery without calling external observers under a lock. They SHALL bound transient history and reclaim finished subscriptions and unneeded Process references while preserving required exit results and durable evidence.

#### Scenario: Observation overlaps publication and exit
- **WHEN** concurrent readers join during publication and the Process exits
- **THEN** retained records cross the replay boundary once in commit order and late wait readers can still observe exit

#### Scenario: A subscriber goes away
- **WHEN** an observer cancels a pending tail or loses access
- **THEN** the read ends without requiring another append and other readers keep their offsets

### Requirement: Union directory pages share an open listing
MountFs SHALL merge contributing listings in mount order once per open, bounded by the listing budget and continuing authority.

#### Scenario: A directory spans pages
- **WHEN** several mounts supply the same name and a reader requests successive pages
- **THEN** the first entry wins, pages retain stable order and reopening refreshes the listing
- **AND** revocation prevents further reads through the affected grant
