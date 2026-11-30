# Operations: daemon, environment, exit status, troubleshooting

## Daemon lifecycle

Install and remove Handover using the [user guide](../user-guide.md#install-and-pair).
`handoverd` runs without arguments; `--version` prints its version and exits.
SIGTERM or SIGINT stops it gracefully, including its helper and idle inhibitor.
Restarting rebuilds runtime state. Trusted native peers can reconnect using
saved endpoints without pairing again.

The user unit in `packaging/systemd/handoverd.local.service` restarts on failure,
uses `NoNewPrivileges` and a private runtime directory, and restricts socket
address families to Unix, IP, and netlink.

## IPC socket and state paths

The daemon listens on a Unix socket derived from the runtime directory:

- Directory: `$XDG_RUNTIME_DIR/handover`, created by the daemon and by
  systemd with mode 0700.
- Socket: `$XDG_RUNTIME_DIR/handover/handoverd.sock`.
- `XDG_RUNTIME_DIR` must be set and absolute. Without it, every command
  that needs the daemon exits 1.

Other state locations:

- Messaging attachment staging and import roots live below
  `${XDG_STATE_HOME:-~/.local/state}/handover`. Operators may select a
  private absolute staging root with `HANDOVER_GMESSAGES_STAGING_DIR`.
  See the [helper contract](../gmessages-helper.md).
- Native trust records live in the native backend directory managed by
  `handover-native`.

## Environment variables

- `HANDOVER_GMESSAGES_HELPER`: explicit path to the Google Messages
  helper binary. When unset, `handoverd` prefers the bundled
  `handover-google-messages-helper` beside the daemon, then the native helper
  on `PATH`. Missing explicit overrides keep messaging
  dormant. Session errors do not switch helpers or resend operations.
- `HANDOVER_GMESSAGES_STAGING_DIR`: private absolute root for helper
  attachment staging. Optional.
- `HANDOVER_CLIPBOARD_MIRROR`: set to `1` to enable Linux-to-phone
  background clipboard mirroring at daemon start. Off by default. The
  `clipboard-mirror` command changes the same flag at runtime.
- `HANDOVER_INHIBIT_ON_CONNECT`: set to `0` to disable automatic desktop idle
  inhibition while a phone is connected. Explicit keep-awake requests still apply.
- `HANDOVER_NATIVE_SMOKE_PORT`: debug builds only. Forces the native
  backend to listen on a fixed port for smoke tests.

## Messaging storage

[Message storage and recovery](../message-storage.md) documents the normalized
cache, history archive, drafts, size settings, and `HANDOVER_MESSAGING_CACHE=0`.
These files contain plaintext private content. Stop the daemon before removing
state; removing only `messaging-cache.json` does not clear the separate archive,
drafts, helper credentials, or outgoing-operation journal.

The [helper contract](../gmessages-helper.md) covers credential handling and
send recovery. See the [user guide](../user-guide.md#privacy-and-security) for
pairing, permissions, and logging rules.

## Attachment retention

Staged and imported attachments are transient transfer data with
bounded retention, swept at daemon startup:

- Daemon imports below
  `${XDG_STATE_HOME:-~/.local/state}/handover/gmessages/imported`:
  30 days or 1 GiB, oldest first.
- The native helper sweeps its media staging directory on startup:
  30 days, 512 MiB total, or 1,024 files.
- The daemon admits outbound attachment copies only while its staging
  directory is below 256 MiB and 4,096 files. It removes copies older
  than 7 days before each send and on startup. A full directory rejects
  new attachment sends until space is available.

## Exit status

`handoverctl` exits 0 on success and 1 on any error. Errors include a
missing or relative `XDG_RUNTIME_DIR`, an unreachable daemon, an
unknown or ambiguous device selector, a rejected request, and invalid
arguments such as a bad `screensaver` action or a `place` call without
`--confirm`. Error text goes to stderr with the prefix `handoverctl:`.

## Troubleshooting

Check the daemon and recent logs:

```
systemctl --user status handoverd
journalctl --user -u handoverd --since today
```

When the socket is missing, confirm the runtime directory exists and
the service is active, then restart the service. When a native peer
fails to reconnect, confirm the trust record remains and the saved
endpoint is reachable. Pair again after a revoke or an app reinstall.
For messaging, run `messages sync ACCOUNT` to ask the helper to
re-emit state, and check the helper binary resolves via
`HANDOVER_GMESSAGES_HELPER` or `PATH`.

## Generated artifacts

Man page and shell completions are generated from the `clap`
definitions, so `--help` output stays the source of truth:

- Man page: `docs/man/handoverctl.1`.
- Daemon page: `docs/man/handoverd.8`, rendered from the daemon
  definition in `handoverctl/src/daemon.rs`. `handoverd` serves without
  arguments and supports `--version`.
- Completions: `completions/` with Bash, Zsh, Fish, PowerShell, and
  Elvish files.
- Regenerate with `cargo run -p handoverctl --bin handoverctl-gen -- <out-dir>`
  and copy the results over `docs/man` and `completions/`.
  Packaging installs the man page and completions from those
  directories.
- The test suite fails when the checked-in artifacts diverge from the
  `clap` definitions.
