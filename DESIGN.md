# Design

`handoverd` owns authoritative runtime state; UI and CLI clients are disposable and rebuild their views from daemon snapshots. Frontends consume backend-independent types from `handover-core`; transport details, D-Bus interfaces, and Google protocol objects stay below their adapters.

## Native Android backend

`crates/handover-native` publishes normalized events into `StateStore` with device IDs namespaced as `native:<certificate-fingerprint>`.

- **Identity & pairing:** Linux stores its self-signed certificate, key, and peer allowlist under `${XDG_STATE_HOME:-~/.local/state}/handover/native` with restrictive permissions. Android keeps its private key in Android Keystore. Pairing commits a SHA-256 hash of a random 16-byte nonce in `hello`, reveals it in `pair_open`, and derives an 8-digit verification code from both fingerprints and nonces. Discovery never creates a trust record.
- **Discovery & transport:** Linux advertises `_handover._tcp.local.` via DNS-SD on TCP port `24837` (Dev: `24838`). Manual IP/MagicDNS entry works across LAN and Tailscale. Android retains a bounded set of connection hints, tries the last working route first, and clears hints on unpair. All sessions use TLS 1.3 with mutual certificate pinning; frames are 4-byte length-prefixed JSON capped at 64 KiB.
- **Validation & revocation:** The daemon rejects malformed frames, unpaired peers, mismatched nonce commitments, and invalid confirmations, dropping failed pairing sessions immediately. Revoked phones receive a `revoke` frame so they clear stale pins. Unpairing removes the local allowlist entry and closes the active stream.
- **Android lifecycle:** An explicit user action starts the `connectedDevice` foreground service, which owns transport, discovery, reconnects, and battery/notification/media observers.

## Runtime state & local IPC

- `handoverd` keeps active devices, notifications, and media sessions in memory behind one `RwLock` (short lock acquisitions, never held across `.await`).
- IPC listens on `$XDG_RUNTIME_DIR/handover/handoverd.sock` (directory `0700`, socket `0600`) using protocol 1 newline-delimited JSON with a 16 MiB line limit. See [docs/ipc.md](docs/ipc.md) and [`crates/handover-ipc`](crates/handover-ipc/src/lib.rs).
- Subscriptions return an initial snapshot atomically before streaming events on a bounded 64-message broadcast channel. Slow subscribers recover from a fresh snapshot rather than blocking producers or retaining unbounded history.
- Clients (`handoverctl monitor`, `handover-control`) reconnect every 2 seconds after daemon loss and rebuild state from the new snapshot.

## Clipboard

Bounded text (32 KiB), HTML, URI, and file-backed items (up to 10 MiB) move over the paired TLS session and never enter logs or ordinary snapshots. Up to 25 recent and 25 pinned phone-to-Linux text entries persist in a mode-`0600` state file (`clipboard-history.json`, capped at 900 KiB).

Android 10+ restricts background clipboard reads; explicit sends use the in-app button, notification action, or Quick Settings tile. Optional automatic mirroring uses user-granted `READ_LOGS` + display-over-apps access and skips clips marked sensitive.

## File and URL handoff

URLs travel in bounded control frames. Outbound files are staged privately and streamed over TLS; acceptance means queued, and the receiver reports final completion or failure. Received files write to a private temp file and publish only after full receipt and size verification—never opened automatically. Paged v2 phone-folder downloads support pause/resume up to 8 GiB per file and 10,000 folder entries.

## Notifications & MPRIS desktop bridge

Notification IDs combine device ID and phone notification key. The daemon validates current state before queueing dismissals, actions, or replies; subsequent phone events remain authoritative.

`handoverd/src/desktop/` runs in-process (disable with `HANDOVER_DISABLE_DESKTOP=1`), reading `StateStore` and `StateEvent` broadcasts directly with no loopback IPC socket:

- **Desktop notifications:** Uses the session bus [Desktop Notifications protocol](https://specifications.freedesktop.org/notification/latest/protocol.html), tracking up to 512 active mappings. Startup snapshots stay silent; desktop popup dismissal is local while explicit actions forward to the phone.
- **MPRIS media bridge:** Exports up to 32 phone sessions with a known playback state (64 remembered devices), mapping phone-advertised Play, Pause, PlayPause, Next, and Previous controls. Seeking, Stop, volume, and shuffle/repeat are not exposed. Call-triggered local pauses exclude Handover players to avoid feedback loops.

## Messaging

Conversations belong to messaging accounts (not physical devices) using `handover-core::messaging` types: account-scoped IDs, RCS-first transports, attested capability sets, and separate acceptance vs. delivery states.

The Google Messages service (`crates/handover-google-messages`) runs in-process inside `handoverd` over typed `mpsc` channels (`HelperCommand` / `HelperEvent`), following the normalized contract in [`docs/gmessages-helper.md`](docs/gmessages-helper.md). Google protocol types, cookies, tokens, and keys stay below the normalized boundary; no AGPL code enters this MIT repository.

Normalized accounts, conversations, message windows (300 per conversation), and read state cache to `messaging-cache.json` (disable with `HANDOVER_MESSAGING_CACHE=0`). Restored accounts start offline until the service reports live connectivity.

## User service

`handoverd` runs as a non-root systemd user service under `default.target` with `Restart=on-failure`, restrictive umask, and `NoNewPrivileges`. User installs live under `~/.local`; Arch packages install under `/usr/bin` and `/usr/lib/systemd/user/handoverd.service`.
