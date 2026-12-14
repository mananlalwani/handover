# Desktop IPC protocol 1

`handoverd` owns runtime state and exposes it on `$XDG_RUNTIME_DIR/handover/handoverd.sock` (directory `0700`, socket `0600`). `XDG_RUNTIME_DIR` must be set and absolute.

Protocol 1 is experimental before Handover 1.0. Authoritative Rust types live in [`crates/handover-ipc`](../crates/handover-ipc/src/lib.rs) and [`crates/handover-core`](../crates/handover-core/src/lib.rs). Treat all scoped IDs as opaque and return them unchanged.

## Compatibility policy

Install matching daemon and client releases while protocol 1 is pre-1.0.

- Unknown object fields may be ignored; additive fields must have safe defaults for older readers.
- Required fields, record shapes, units, ID scopes, ordering, and acceptance semantics are part of the contract.
- `hello` reports `supported_protocols`. Clients must not downgrade or retry mutations on a different protocol after an uncertain response.
- Desktop IPC versioning does not version the Android wire protocol.

## Framing and limits

- One UTF-8 JSON object per newline (`"protocol":1` on every request and response).
- Hard line limit: 16 MiB (`MAX_LINE_BYTES`), including the trailing newline. Oversized records return `IpcError::LineTooLong` instead of truncating.
- Connection limit: 64 concurrent IPC connections; 15-second pre-subscription read/write deadlines. Slow clients are closed without blocking others.

## Starting a client

Version check:

```json
{"protocol":1,"method":"hello"}
```

Response:

```json
{"protocol":1,"type":"hello","supported_protocols":[1]}
```

Use separate connections for subscriptions and commands (one in-flight command per command connection, since protocol 1 has no general request ID). Never automatically retry a mutation whose reply was lost.

Subscribe:

```json
{"protocol":1,"method":"subscribe","shares":true,"media":true,"messages":false}
```

All three flags are required (`devices`, `notifications`, and `calls` are always included; `media`, `messages`, and `shares` opt in to their collections; `audio.subscribe` and `phone.audio.subscribe` opt in separately). The initial `subscribed` response returns `devices`, `notifications`, `media_sessions`, `calls`, `messaging_accounts`, `conversations`, `typing_states`, and `read_states`.

## Events and recovery

- Apply `*_added`, `*_updated`, and `*_removed` events by full scoped ID. Subscription registers its receiver before taking the initial snapshot, so clients must upsert by ID rather than duplicating entries or replaying startup alerts.
- The broadcast channel retains 64 events. Lagging subscribers receive a replacement `snapshot` for their subscribed collections (superseding missed transitions).
- On EOF, malformed framing, or unsupported protocol, drop the connection and partial buffers, reconnect, and subscribe again. Never replay previously accepted commands.
- `messages.history` returns `history` with an optional opaque `cursor_next` (stop paging when absent or repeated).

## Acceptance and outcomes

Command responses report acceptance, not phone completion:

| Response | Meaning |
| --- | --- |
| `command_completed` | Notification command accepted for delivery. |
| `media_accepted` | Media command accepted; wait for a media update. |
| `share_accepted` | Share accepted (may include a transfer ID). |
| `share_progress` | Bytes written to the stream, not confirmed stored. |
| `share_result` | Terminal transfer outcome reported by the backend. |
| `message_accepted` | Messaging command accepted with an operation ID; later status carries outcome. |

Errors carry `type:"error"`, a stable `code`, and a human-readable `message` (plus optional `conversation_id` on history failures). Logs must never contain message bodies, notification text, paths, credentials, or rejected payloads.

## Local messaging workspace

These protocol 1 methods operate on normalized IDs and work even while offline (unknown accounts are rejected):

| Method | Request fields | Response type |
| --- | --- | --- |
| `messages.search_conversation` | `conversation_id`, `query`, `offset` (default 0) | `message_search` (`hits`, `has_more`) |
| `messages.search` | `query`, optional `account_id`, `offset` (default 0) | `message_search` (`hits`, `has_more`) |
| `messages.media` | `conversation_id`, `offset` (default 0, max 10,000) | `message_media` (`conversation_id`, `messages`, `has_more`, `done`) |
| `messages.previews` | `conversation_ids` (max 50) | `message_previews` (`messages`, `done`) |
| `messages.context` | `message_id` | `message_context` (`conversation_id`, `messages`, `done`, optional `cursor_next`) |
| `messages.conversation_settings` | none | `conversation_settings` |
| `messages.save_conversation_settings` | `settings` | `conversation_settings_updated` |
| `messages.workspace` | none | `messaging_workspace` |
| `messages.select` | `location` (or `null` to clear) | `messaging_workspace` |
| `messages.draft` / `messages.save_draft` | `conversation_id` / `draft` | `message_draft` |
| `messages.submit_draft` | `draft` | `message_accepted` (`request_id`) |
| `messages.resolve_draft_send` | bound `draft` | `message_draft` |
| `messages.attachment_draft` / `messages.save_attachment_draft` | `conversation_id` / optional `file_url`, `mime`, `queued_files`, `revision` | `message_attachment_draft` |
| `messages.send_files` | `conversation_id`, file URLs, optional caption | `message_accepted` |
| `messages.attachment_send` | bound attachment draft (`resolve: true` to finalize) | `message_attachment_draft` |
| `messages.open` | `account_id`, `addresses` | `message_accepted` (`request_id`) |
| `messages.typing` | `conversation_id` | `conversation_accepted` |
| `messages.delete` | `message_id` | `message_accepted` (`request_id`) |
| `messages.archive_conversation` | `conversation_id`, `archived` | `message_accepted` (`request_id`) |
| `messages.delete_conversation` | `conversation_id` | `message_accepted` (`request_id`) |

- **Conversation settings:** desktop-only flags (`pinned`, `archived`, `muted`, `unread_reminder`) with optimistic `revision` checks, up to 512 records. Archiving in the UI also calls `messages.archive_conversation` when the account is online to sync archive state to the phone.
- **Search, media & previews:** read saved history only (never fetch from the provider). Search caps queries at 256 chars / 16 prefix terms and returns up to 25 hits per page; media returns up to 16 attachment messages per page; context returns up to 22 messages around the anchor with an optional `cursor_next`.
- **Drafts & attachment queues:** text and attachment drafts carry independent revisions (conflicts return `draft_conflict`). Up to 10 queued attachments per conversation; all uploads finish before submitting one message. Binding a draft to a `pending_operation` prevents concurrent edits until resolved (`Sent`/`Delivered`/`Displayed` clears the draft; `Failed`/`Rejected`/`Unknown` releases the binding and keeps the draft for manual review).

## Phone viewer drops

`share.viewer_file` takes `device_id`, `session_id` and a local `file_url`. After staging the file, the daemon checks that the same phone session is connected and has screen permission when it queues the transfer. If the session ended, the daemon discards the staged copy. A viewer must never retry a refused drop as `share.file`.

Subscribe to shares before sending. Match `share_result` by both device and transfer ID. `share_accepted` confirms queueing only. Closing the viewer does not recall an accepted transfer.

## Camera requests

`capture.request` takes `device_id`, an existing local `directory` and a boolean `scan` (true for PDF, false for JPEG). The directory stays on Linux. Acceptance only queues a prompt. A completed save publishes a file through `share_received`. Closing the prompt, declining or expiring creates no completed file. One request per paired device is valid for 15 minutes in the current daemon session.

## Contacts

A legacy `contacts.list` request returns one `contacts` response. For large address books, request a consistent snapshot in pages.

```json
{"protocol":1,"method":"contacts.list","paged":true,"omit_photos":true}
```

With `paged` enabled, an optional `device_id` selects one phone and `omit_photos` defaults to false. The daemon sends zero or more `contacts_page` responses of up to 64 contacts each, followed by a `contacts` response with an empty list. Consume the final response before sending another request. Discard incomplete snapshots on disconnect. Older daemons may return all contacts in one `contacts` response and ignore filters, so clients must also apply requested filters locally.

## Browser pages

- `pages.continue` takes `device_id`, `url` and `title` (empty if unavailable). Only HTTP(S) addresses without credentials are eligible. A `share_accepted` response confirms queueing. Older phones receive an ordinary URL share.
- In `transfers.list`, a received resource of kind `page` has an opaque `id`, `url`, `origin` and `title`. Treat all page content as private. The daemon keeps at most one per device for 15 minutes. Refresh the snapshot on `share_received` or `pages_changed` in the share subscription.
- `pages.action` takes the current `id` and a boolean `open`. False dismisses it. True requests the default browser. A successful launcher exit consumes the item. Failed launches leave the original offer available until dismissal, replacement or expiry. A `native_accepted` response cannot confirm that the browser loaded the page.

## Recent transfer activity

`transfers.list` returns `transfer_activity` with up to 128 session-local records (`received`, `progress`, `result`, `download`), newest first, coalesced by device and transfer ID. Forgetting a device clears its entries; daemon restart clears completed session history without deleting received files.

## Requested phone files

- `files.list` (`device_id`, relative `path`, optional `cursor`) returns `filesystem_queued` (`request_id`); the matching `filesystem` event delivers entries and optional `cursor_next`.
- `files.download` (`device_id`, relative `path`) and `files.control` (`device_id`, `transfer_id`, `control`) return `file_download` with `revision`, `progress`, `controls` (`cancel`/`resume`), and `state` (`queued`, `preparing`, `receiving`, `verifying`, `paused`, `cancelled`, `completed`, `failed`).
- For the same device and transfer ID, apply only newer positive revisions. A higher revision can requeue a resumed transfer. Completed, failed and cancelled downloads remain terminal. Legacy senders with no revision use zero.
- Requires paired v2 file-transfer capability (`hello.files_v2`). Limits: 8 GiB per file, 10,000 folder entries, 32 unfinished jobs, 2 active jobs, and 16 GiB reserved partial data. Unfinished jobs restore as `paused` across daemon restarts and never resume automatically. Android tree URIs, document IDs, and absolute paths never enter public IPC.

## Phone volume and call audio

- `phone.audio.subscribe` opts into phone volume and call-routing updates and returns current `call_audio_controls`.
- `volume.list`, `volume.refresh`, and `volume.set` (`device_id`, `kind`: `media`/`ringtone`/`alarm`/`call`, `level`) manage phone volume when `volume_control` is advertised. Actual levels arrive via `device_volume` events; command outcomes arrive via `device_volume_result`.
- `calls.audio.controls` and `calls.audio.configure` (`expected_revision`, optional `selection`) manage laptop Bluetooth call-audio routing using opaque `endpoint_id`, `input_id`, and `output_id` identifiers (`waiting_for_call`, `routing`, `failed`).

## Local device names

`devices.rename` (`device_id`, `name`, up to 80 trimmed Unicode characters without control characters; empty clears) persists a desktop-only nickname and broadcasts `device_updated`. Works offline and does not alter the phone's identity or pairing.

### Phone app discovery

`apps.list` takes a `device_id` and returns `DeviceApps` with an unsupported, disabled or available result. Available lists contain opaque IDs, display names and a truncation flag. The daemon requests a fresh list for the paired session without storing it or broadcasting it to subscribers. Only one query per peer can be outstanding. It expires after five seconds. `app.launch` remains a separate request requiring approval on the phone.
