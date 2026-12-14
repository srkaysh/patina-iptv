# Recording, parental access and on-demand

Part of the [Architecture](../architecture.md).

Recording jobs live in `iptv_core::recording`, with the repeating rules of
earlier versions, kept only so they can be read, listed and retired. The remote and
touch screen model lives in `iptv_presentation::recording`. It supplies row
shortcuts, menu actions, labels and pending state. The app's
`recordings_view` sends a job ID and named action to `RecordingsStore`.
The store calls the runtime through its port. A delete confirmation belongs
to one prompt, and a write result belongs to one pending request.

Guide and verified Sports recordings carry the original airing and playlist
incarnation through parental approval. Both use the same recording submission
path. The accepting transaction checks the original window and stored title
even when the capture window has been adjusted. A Guide gap must still be
empty. Sports also requires the original subtitle, including its absence.
The Sports workflow still checks the matchup and originating session before
submission. The fullscreen channel toggle can record without a listing.

SQLite stores source-scoped intent without resolved stream URLs.
Cancel and the scheduler both require a Scheduled job at the write.
If the scheduler wins, Cancel cannot signal the worker. Stop remains
available for an active capture. Jobs are host-local and are removed from
portable snapshots and restores.
Snapshots also drop downloaded guide programs and mark each stored guide as
never downloaded, so the restored app fetches the guide at its first start.

Recorders write MPEG-TS independently of rendered players, using the playback
relay for every upstream request and adaptive child. The runtime reserves
connections before recording or changing a viewing surface, retaining an
active lease's account identity across playlist edits
([shared live inputs](live-inputs.md) covers sharing a connection and the
budget for unknown account associations). Retries retain a surface's existing
reservation; desktop PiP reserves no additional provider connection.

Media is private but unencrypted in a `-recordings` sibling of the catalog
directory, excluded from OS backups and untouched by catalog directory
swaps. Playback uses a read-only random-capability HTTP server with byte-range
support, so both native player hosts keep their guarded HTTP path. Deletion
refuses the file currently playing. Interrupted jobs recover captured media
as partial recordings; publication never overwrites an existing media file.
Native recording ownership is independent of the UI service epoch. A host
shares recording state and account budgets across engine recreation while a
process-wide storage lock excludes competing processes. Android supplies a
sticky foreground service and a wake lock while a capture runs; a desktop
holds the computer from idle sleep. Nothing registers a login item, a wake
timer or a boot receiver, and iPad background capture is not implemented.
Accepted jobs do not depend on viewing unlocks.
Independent UI and recording services share per-directory filesystem gates
for private playlist publication and recovery, so opening one service cannot
remove another service's active encrypted temporary file.

Retained-media playback reports source-token-scoped timelines and numbered seek
acknowledgements. Seeking preserves the player surface and pause state; stale
observations cannot undo a newer seek. Recording and on-demand resume metadata
live in the encrypted catalog, independently of retained media bytes.

Parental policy and unlock scopes live in `iptv_core::parental`. The PIN
dialog state lives in `iptv_presentation::parental`.
The native runtime stores salted one-way PIN/recovery verifiers, durable attempt
backoff and source-qualified blocks. Provider/category membership is checked
from current storage at native admission, with final grant checks before
handing resolved streams to the decoder. Suspending a mobile player requires
fresh shell authorization before it can open its retained URL again.

The on-demand catalog renders source/content identities, provider details,
seasons/episodes and persisted progress. Temporary provider links are resolved
again on retry; source-incarnation checks reject stale detail/progress work
following source deletion and recreation. These native recording, parental
and VOD APIs remain experimental outside
[runtime contract v1](service-contract.md#capability-and-compatibility-policy).
