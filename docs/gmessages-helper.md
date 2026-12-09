# Google Messages helper contract

The bundled `handover-google-messages-helper` is the default. Discovery checks
beside the daemon, then `PATH`; `HANDOVER_GMESSAGES_HELPER` overrides it. Session
failures never switch helpers or retry sends.

The [native client](../google-messages/README.md) owns Google protocols,
authentication, pairing, encryption, and media. Public clients use normalized
Handover models. `handover-gmessages-helper` is an explicitly selected loopback
helper for development and tests.

## Layout

```text
handoverctl / handover-messages / handover-control
        |  Unix socket, protocol 1, messages.*
handoverd (MIT)
  owns normalized messaging state
        |  helper IPC v1: JSON lines on helper stdin/stdout
native client or loopback helper
  credentials, pairing, relay, media
```

[Helper wire types](../crates/handover-gmessages/src/contract.rs) use
`HELPER_PROTOCOL = 1`; public clients use `handover-core` types. Communication
uses JSON lines on stdin/stdout, without FFI. `crates/handover-gmessages` owns
framing, normalization, staging, and supervision. Google wire types and protocol
implementations stay in the native client.

## Commands and events

Daemon → helper: `hello`, `login` (base64 bundle on the pipe, never argv),
`logout`, `list_conversations`, `fetch_history`, `fetch_message`, `send_text`, `send_media`,
`send_media_batch`, `react`, `mark_read`, `typing` (start only; there is no stop),
`delete_message`, `open_conversation`, `sync`, `shutdown`.

Helper → daemon: `hello`, `account`, `account_removed`, `pairing` (opaque
prompt), `conversations`, `conversation_removed`, `messages`,
`message_removed`, `message_lookup`, `status`, `send_status`, `typing`, `read`,
`command_result`, `error`,
`diagnostic`.

Diagnostics contain only a closed enum code. Typing receiver codes distinguish
waiting for phone settings, attempting registration, registered, an open receive
connection, authentication required, registration rejected, and retrying. The
daemon journals these codes without provider text, account addresses, or tokens.
They describe receiver lifecycle evidence and do not imply that a peer is typing.

Unknown protocol versions fail the handshake. Lines over 1 MiB and bad JSON
are dropped without echoing content. Unknown status tokens and capability
names are rejected, not coerced. There are no capabilities for edits,
membership changes, or disappearing messages. An `error` completes a history
read only when it carries that read's `fetch_id`.

`full: false` merges records; `full: true` reconciles an authoritative generation,
removing omitted records. Bounded chunks share a `generation`; only the last
sets `full`. Never reconcile middle chunks. An empty generation removes old
inventory. `full: true` requires `generation`; other events are incremental.
Explicit history responses must echo `fetch_id`.

Optional `reply_preview` is a provider excerpt, not an original message or proof
it still exists. Keep it when original lookup fails. Reply targets prefer phone
message IDs when the phone supplies the mapping, falling back to transport IDs.
Text and adjacency never establish identity. Older caches may omit previews.

`fetch_message` requests account, conversation, message, and `fetch_id`.
`message_lookup` must echo that scope and return the exact message or explicit
absence. Empty action-36 completion supplies no original content. Validated
originals can be archived; lookup never establishes a history window or read receipt.

Online `messages.context` uses lookup when the archive lacks the original.
`refresh: true` refreshes metadata from the saved provider page, or single-message
lookup if no boundary exists. Only the exact requested identity completes a
refresh. This repairs stale cached reply targets before following them. Failed
resolution keeps the conversation visible. Concurrent lookups share work, capped
at 64 messages and eight callers each; timeouts release slots.

The native client maps reaction actors to the normalized self participant only
when authenticated conversation inventory attests the provider participant ID as
self. Its private alias index is scoped to account and conversation, capped at
10,000 entries and 4 MiB of alias text. Unknown actors remain unknown. Public
models never carry the private alias index.

The native helper routes `mark_read` through its existing receive owner. It sends
the independently observed phone action, waits for its correlated completion,
and refreshes authenticated conversation inventory. Only the returned unread count establishes
the resulting `read` state. HTTP acceptance and command queuing do not prove a
read effect. A newer unread message can keep `unread: true` after the request.

`command_result ok` is acceptance, not delivery. `sent` / `delivered` /
`displayed` arrive only as later `status` events.

## Incoming typing

The native helper receives direct RCS composing signals through a separate
Tachyon connection and publishes normalized `TypingState` updates. The ordinary
phone-relay receive stream does not carry these signals.

Authenticated phone settings supply one RCS identity and service endpoint.
Registration uses the saved account proof, persisted web device identity, and a
fresh P-256 public key. Tokens and wire models remain inside the native client.
Transient failures use bounded backoff; authentication and registration rejections
wait for new settings or a new phone-relay receive owner.

Plaintext composing events require an exact participant-address match to one
known direct RCS conversation. Unknown, ambiguous, group, and encrypted events
remain unsupported and unacknowledged. Supported events are acknowledged after
publication. Active state expires using the refresh interval or RFC default of
120 seconds. Duplicate, stale, future, and reordered signals cannot revive it.
Idle events, changed settings, and disconnection clear it. XML size and node
counts are bounded; DTD processing is disabled.

First-party source builds are recorded in [protocol evidence](../google-messages/protocol-evidence.md#incoming-typing).

## Contract fixtures

Update `crates/handover-gmessages/tests/fixtures/helper-events.jsonl` when changing
the helper contract. Run the Rust workspace tests to check framing, normalization,
loopback behavior, and daemon integration.

## Secrets and files

`handoverctl messages login <account>` reads stdin or `--from-file`. The CLI
base64-encodes the bundle locally and sends it through the local socket and
helper pipe. Keep bundles out of command arguments, logs, and crash reports.
The limits are 1 MiB per IPC line, 192 KiB for the raw CLI bundle, and 256 KiB
for the encoded helper login bundle. The daemon does not persist the bundle.

Native pairing records use random persisted Handover account aliases and private
files under `handover/gmessages-native/confirmed` in the state directory. Required Google authentication uses desktop Secret Service.
Directories use mode 0700 and files use mode 0600. Pairing prompts are displayed
without logging or persistence.

`python3 scripts/test-secret-service.py` validates the credential-store adapter
against a private GNOME Keyring instance with dummy authentication. It exercises
locked and unavailable stores, real unlock notifications, restart persistence,
record rejection, and deletion.

Helper attachment paths must sit under an approved root, be regular
non-symlink files, and stay size-bounded. Loopback uses
`.../handover/gmessages/staging`. The native helper stages media below its private
`staged/native-media` directory. Before adding attachments to normalized state,
the daemon copies
each file through a no-follow descriptor into
`.../handover/gmessages/imported`. Clients never keep helper-controlled paths.

`messages logout` revokes on the helper and deletes local secrets. The daemon
drops the account on `account_removed`. The native helper requires a positive
phone unpair result before deleting a confirmed account's credentials; offline
or uncertain attempts retain them. Authentication failures must report
that pairing is required. On connect, `hello` lists persisted sessions so a
restarted daemon can restore its account list.

## Running the helper

The helper is optional. `HANDOVER_GMESSAGES_HELPER` selects an explicit binary.
Otherwise discovery follows the native-first order described above.
If no helper is available, messaging stays disabled. Other backends keep working.

Native recovery uses 1 to 60 second backoff for network failures, HTTP timeouts and
rate limits, temporary RPC failures, authenticated session/inactivity timeouts,
incomplete receive streams, queue overflow, and missing, locked, or unavailable
credentials. Unlock notifications expedite credential retries; timers provide
fallback. login1 resume reopens receive connections and expedites retries.
Accepted mutations finish before connection replacement and are never replayed.
Expired tokens use registration renewal; stale inventory starts a fresh connection.
Receive streams have no fixed total lifetime; connection attempts and ordinary
requests keep timeouts.

Recovery rules:

- Invalid credentials, session preemption, typed authentication failures, and
  receive-frame validation failures are terminal. Missing credentials wait for
  availability instead.
- Unclassified responses, RPC failures, and RPC `UNKNOWN` reconnect after 60 seconds.
  Recognized API rejections remain terminal even with `UNKNOWN`.
- Cancelled/aborted receive RPCs use normal backoff.
- Cursor, unread-count, and direct-participant validation failures retry after
  60 seconds with fresh inventory. Invalid records stay rejected.
- Registration renewal retries connection failures only before submission.
  A lost reply or server rejection is terminal, preventing uncertain replay.

The journal records fixed credential, RPC, rejection, response, and registration
categories without helper text or payloads.

After connecting, the daemon
syncs known accounts and requests catch-up syncs for accounts the helper
announces. It allows at most 64 in-flight requests and waits up to four minutes
for a command. Message windows hold 300 messages per conversation, and history
pages contain at most 100. Staged attachments are limited to 50 MiB, with
32 KiB streaming buffers and the same basename rules as native shares.

Helper exit disconnects its accounts and fails pending messaging requests;
other daemon state remains. Clean daemon shutdown stops the helper. After an
unclean kill, the next generation replaces an orphan.

Logs contain IDs, counts, and delivery states. Bodies, names, addresses, prompts,
credentials, and media stay out. `redact_command` strips bundles before logging.

## Loopback helper

Build the test helper explicitly with
`cargo build -p handover-gmessages --features loopback-test --bin handover-gmessages-helper`.
It is never discovered automatically. Use `HANDOVER_GMESSAGES_HELPER` to select
it for a test run.

The loopback helper supplies one RCS direct conversation, one SMS thread, and
one RCS group. Login stores the bundle and finishes pairing on the next sync.
Sends advance through `accepted → sent → delivered → displayed`, one step per
sync. These simulated results support daemon, CLI, UI, and contract tests.

## Native helper

Browser setup uses daemon IPC `messages.setup.begin` and `messages.setup.end`
with an opaque lease ID. `messaging_setup_paused` confirms helper shutdown and
reports `expires_after_seconds`; `messaging_setup_resumed` accepts resumption
without claiming connectivity. The lease expires after fifteen minutes. These
methods expose no Google material and do not change helper IPC v1. Authentication
and pairing remain in native session and credential stores.

Build and run the native MIT helper:

```sh
cargo build -p handover-google-messages --bin handover-google-messages-helper
HANDOVER_GMESSAGES_HELPER=target/debug/handover-google-messages-helper handoverd
```

One receive stream per active account carries updates, reads, and bounded sends.
Accounts become online only after authenticated phone activation. Sending
capabilities require an authenticated phone permission response.

The helper uses the daemon outgoing operation ID as a temporary protocol
identifier. An exact account and conversation match binds the phone-assigned
message ID; content and timestamps never establish identity. Late evidence can
resolve an unknown send without replaying it.

Native media uses authenticated chunked AES-256-GCM framing and bounded service
uploads. Files are limited to 50 MiB. Redirects and automatic send retries are
forbidden. Downloaded originals are authenticated before staging; missing
originals retain attachment metadata without substituting a preview.

Helper media staging retains at most 1,024 files, 512 MiB total, for 30 days.
The daemon imports attachments into its own private cache before publishing
normalized paths. Keys and blob references remain below helper IPC.

Capabilities are available only when advertised by the selected helper. The
contract has no message edits, membership changes, or disappearing messages.
See [known limitations](KNOWN_LIMITATIONS.md) for unavailable native operations.

See [message storage and recovery](message-storage.md) for normalized cache,
archive, draft storage, privacy, and persistence settings.

Online accounts with completed inventory catch up cached conversations in the
background, one history request per account. Each conversation fetches at most
300 recent messages, following native pages of at most 50 until cached records,
end-of-history, or the bound. Live updates keep merging and persisting; windows
remain capped at 300.

Saved complete pages serve local reads. Newer online activity refreshes the
newest page first; failure reports unavailable history. Larger requests and
older gaps can also fetch records.

Unsupported history content publishes validated records incrementally, then
fails the read without completing or acknowledging its partial page. Mixed push
batches likewise publish valid records without acknowledging unsupported ones.
Malformed records reject the batch. The authenticated connection stays open.

Phone-confirmed deletion records use the existing normalized `deleted` flag,
retain their message identity, sender, and timestamp, and discard text,
attachments, reply previews, and reactions. Clients display a deletion label.
Empty content alone does not attest deletion.

## Outgoing operation recovery

The daemon records text and media sends before helper submission in
`handover/outgoing-operations.json` under the state directory. This journal is
separate from the optional message-content cache. It contains normalized IDs,
operation kind, timestamps, outcome, and an optional provider message ID.
It contains no message text, captions, attachment paths, or credentials.

The journal retains up to 512 operations. When full, a new send replaces the
oldest resolved or unknown operation; it does not evict an active submission or
accepted send. If all records are active, new sends are rejected before submission.
Atomic writes use private files and directories. A journal that cannot be restored
is preserved, and new sends fail before submission until the file is repaired.

The additive helper `send_status` event carries `request_id`, `account`,
`conversation`, optional `message`, and the existing normalized `status` token.
It correlates temporary and final provider message IDs with one daemon operation.
Generic message `status` events continue to update delivery evidence once a final
message ID is known. Older helpers without `send_status` can accept sends, but
cannot correlate them with delivery evidence in outgoing-operation records.

`messages.outgoing` returns bounded chunks with a final `done` marker. Messaging
subscriptions send nonempty outgoing snapshots after the initial state snapshot
and after lag recovery, before queued live events. A state snapshot resets the
client's outgoing collection; `outgoing_operation` and
`outgoing_operation_removed` events maintain it afterward.

On daemon restart, helper disconnection, or ten minutes without evidence beyond
acceptance, unresolved operations become `unknown`. A submitted send that loses
its acknowledgement reports `send_outcome_unknown`, rather than claiming rejection.
Late provider evidence can resolve an unknown operation. No journal entry triggers
a resend. Check the conversation before explicitly sending again. Confirmed sent,
delivered, displayed, and failed outcomes survive restart; logout removes the
account's operation records.
