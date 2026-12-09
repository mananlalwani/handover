# Message storage and recovery

`handoverd` keeps bounded in-memory message windows and persists normalized state and fetched history locally. These files contain plaintext private message content (protected by `0700` directories and `0600` files, not encrypted at rest) and are not a complete backup of provider history.

## Files and limits

All files live under `${XDG_STATE_HOME:-$HOME/.local/state}/handover/`:

- **`messaging-cache.json`**: restores account labels, conversations, message windows, read state, history markers, and last synced contacts (32 MiB limit; prunes older messages to fit; corrupt or unsupported versions are skipped rather than partially loaded). Restored accounts start offline until the live service reports connectivity.
- **`messaging-workspace.sqlite`**: stores drafts and last selected conversation/message (up to 128 nonempty drafts, 16 MiB DB limit; text drafts up to 8,000 chars / 64 KiB; independent revision tokens for text and attachment drafts).
- **`messaging-draft-files/`**: daemon-owned copies of unsent attachments (up to 32 active files, 50 MiB each, 256 MiB total).
- **`messaging-history.sqlite`**: stores fetched messages and page boundaries beyond the live window (default 1,024 MiB limit; configurable from 16 to 1,048,576 MiB).

## Archive size and full storage

Query or change the archive limit via IPC protocol 1:

```json
{"protocol":1,"method":"messages.archive_settings"}
{"protocol":1,"method":"messages.archive_settings","limit_mib":2048}
```

Lowering below current `used_bytes` is rejected (it never deletes older messages). The archive does not auto-evict when full; overflowing writes fail cleanly while preserving prior pages. If the archive fails to open at startup, the daemon logs the error and continues without silently deleting or recreating it.

## Search and drafts

- Saved-message search builds a local SQLite FTS5 index on first use (counted toward the archive limit, excludes deleted messages, never fetches unseen history).
- Draft updates check `revision` and return `draft_conflict` on stale writes. If the workspace DB cannot open, the daemon falls back to session-only drafts (`persistent: false`).

## Disable persistence

Set `HANDOVER_MESSAGING_CACHE=0` in `handoverd`'s environment (e.g., via `systemctl --user edit handoverd.service`) to disable cache loading/writing and the history archive. Drafts and selections then stay session-only. This does not delete existing files, disable `outgoing-operations.json`, or remove desktop Secret Service credentials.

## Removal

Confirmed account and conversation removals purge their archived records, and message removals invalidate affected pages (not a secure erase of free SQLite pages). Stop `handoverd` before manually deleting state files, and never attach state files to bug reports.

Source owners: [`messaging_cache.rs`](../handoverd/src/messaging_cache.rs), [`messaging_archive.rs`](../handoverd/src/messaging_archive.rs), and [`ipc_server/messaging/`](../handoverd/src/ipc_server/messaging/mod.rs).
