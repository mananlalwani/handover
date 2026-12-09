# Google Messages service contract

`handoverd` runs the independent Google Messages client ([`crates/handover-google-messages`](../crates/handover-google-messages)) in-process over typed Tokio `mpsc` channels (`HelperCommand` / `HelperEvent`). Google protocol types, authentication, pairing keys, and media encryption stay below the normalized contract; public clients consume `handover-core` models.

## Layout

```text
handoverctl / handover-control (--messages)
        │  Unix socket, protocol 1 (messages.*)
handoverd (MIT)
  owns normalized messaging state, cache, archive, and outgoing journal
        │  in-process typed channels (HelperCommand / HelperEvent)
crates/handover-google-messages (MIT, with Apache-2.0 UKEY2)
  credentials, pairing, Tachyon relay, media encryption & staging
```

Authoritative contract types live in [`crates/handover-google-messages/src/contract.rs`](../crates/handover-google-messages/src/contract.rs) (`HELPER_PROTOCOL = 1`).

## Commands and events

- **Daemon → service (`HelperCommand`):** `hello`, `login` (base64 bundle, never via argv), `logout`, `list_conversations`, `fetch_history`, `fetch_message`, `send_text`, `send_media`, `send_media_batch`, `react`, `mark_read`, `typing` (start only), `delete_message`, `open_conversation`, `sync`, `shutdown`.
- **Service → daemon (`HelperEvent`):** `hello`, `account`, `account_removed`, `pairing` (opaque prompt), `conversations`, `conversation_removed`, `messages`, `message_removed`, `message_lookup`, `status`, `send_status`, `typing`, `read`, `command_result`, `error`, `diagnostic`.

Key semantics:

- `command_result ok` means acceptance, not delivery; `sent` / `delivered` / `displayed` arrive later as `status` or `send_status` events.
- `full: false` merges records; `full: true` with a `generation` reconciles authoritative inventory (removing omitted records).
- `fetch_message` / `message_lookup` resolves a single quoted-reply target by exact account, conversation, and message scope (concurrent lookups share work, capped at 64 messages and 8 callers each).
- Reaction actors map to self only when authenticated conversation inventory attests the provider participant ID as self (private alias index capped at 10,000 entries / 4 MiB).
- `mark_read` runs the phone action and refreshes authenticated conversation inventory; only the returned unread count updates `read` state.
- Phone-confirmed deletions set `deleted: true` while keeping message identity, sender, and timestamp and clearing text, attachments, reply previews, and reactions.
- Diagnostics emit only closed enum codes without provider text, addresses, or tokens.

## Incoming typing

Direct RCS composing signals arrive on a separate Tachyon connection (not the main phone-relay receive stream) and publish normalized `TypingState` updates:

- Uses authenticated phone settings (one RCS identity and endpoint), saved account proof, persisted web device identity, and a fresh P-256 key.
- Plaintext composing events require an exact participant-address match to one known direct RCS conversation. Unknown, ambiguous, group, and encrypted events are ignored and unacknowledged.
- Active state expires after the refresh interval (or RFC default 120 s); idle events, settings changes, and disconnect clear it. XML size and node counts are bounded with DTD processing disabled.

See [protocol evidence](../google-messages/protocol-evidence.md#incoming-typing) for observed wire behavior.

## Secrets, staging, and setup

- **Credentials:** Google authentication is stored in desktop Secret Service; confirmed pairing records live in private files (`0700` dirs / `0600` files) under `handover/gmessages-native/confirmed`. Login bundles are bounded at 192 KiB raw / 256 KiB encoded and never logged or persisted by the daemon. Validate Secret Service integration with `python3 scripts/test-secret-service.py`.
- **Browser setup:** Uses daemon IPC `messages.setup.begin` / `messages.setup.end` with an opaque lease ID (15-minute expiry) to pause the in-process service cleanly during sign-in without exposing Google material.
- **Media & staging:** Media uses authenticated chunked AES-256-GCM framing (50 MiB limit, no redirects, no automatic retries). Staged downloads live under `staged/native-media` (swept at 30 days / 512 MiB / 1,024 files) and are copied via no-follow descriptors into `.../handover/gmessages/imported` before entering normalized state.
- **Logout:** Requires a confirmed phone unpair result before deleting a confirmed account's credentials; offline or uncertain attempts retain credentials.

## Session lifecycle and recovery

- Transient network, HTTP timeout/rate-limit, temporary RPC, stream interruption, and locked/unavailable credential errors use 1–60 s backoff (expedited on Secret Service unlock or `login1` resume).
- Invalid credentials, session preemption, typed auth failures, and frame-validation failures are terminal. Accepted mutations finish before connection replacement and are never replayed.
- In-flight requests are capped at 64 with a 4-minute timeout. Live message windows hold 300 messages per conversation; background catch-up fetches up to 300 recent messages in pages of 50.
- Logs record IDs, counts, and fixed categories only—never bodies, names, addresses, prompts, credentials, or media.

## Outgoing operation recovery

The daemon journals text and media sends before submission in `handover/outgoing-operations.json` (up to 512 records; contains normalized IDs, kind, timestamps, outcome, and optional provider message ID—no text, captions, paths, or credentials).

- `send_status` correlates the temporary operation ID with the phone-assigned message ID once known.
- On daemon restart, service disconnect, or 10 minutes without post-acceptance evidence, unresolved operations become `unknown` (never automatically retried). Late evidence can still resolve an `unknown` record.
- Logout removes the account's outgoing records.

See the [user guide](user-guide.md#daemon-configuration-and-storage) for local cache, archive, and draft storage details.
