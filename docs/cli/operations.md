# Operations: daemon, environment, and troubleshooting

## Daemon lifecycle

`handoverd` runs without arguments (`--version` prints its version and exits). `SIGTERM` or `SIGINT` stops it gracefully, including in-process services and idle inhibitors. Restarting rebuilds runtime state; trusted phones reconnect automatically.

The user unit (`packaging/systemd/handoverd.local.service`) restarts on failure, sets `NoNewPrivileges`, uses a private runtime directory, and restricts socket families to Unix, IP, and netlink.

## Socket and state paths

- **IPC socket:** `$XDG_RUNTIME_DIR/handover/handoverd.sock` (directory mode `0700`; `XDG_RUNTIME_DIR` must be set and absolute).
- **State root:** `${XDG_STATE_HOME:-~/.local/state}/handover` (native trust records, clipboard history, message cache/archive, and attachment staging).

## Environment variables

- `HANDOVER_DISABLE_DESKTOP=1`: disables the in-process D-Bus notification and MPRIS bridge (for headless setups).
- `HANDOVER_GMESSAGES_STAGING_DIR`: optional private absolute root for Google Messages attachment staging.
- `HANDOVER_CLIPBOARD_MIRROR=1`: enables Linux-to-phone background clipboard mirroring at startup (off by default; toggle at runtime with `handoverctl clipboard-mirror`).
- `HANDOVER_INHIBIT_ON_CONNECT=0`: disables automatic desktop idle inhibition while a phone is connected.
- `HANDOVER_MESSAGING_CACHE=0`: disables on-disk messaging persistence (see [message storage](../message-storage.md)).
- `HANDOVER_NATIVE_SMOKE_PORT`: debug builds only; binds the native backend to a fixed port for smoke tests.

## Attachment retention

Transient attachment caches are swept on startup:

- Imported attachments (`.../gmessages/imported`): 30 days or 1 GiB, oldest first.
- Google Messages media staging: 30 days, 512 MiB, or 1,024 files.
- Outbound attachment copies: 7 days, max 256 MiB / 4,096 files (rejects new sends when full).

## Troubleshooting

```sh
systemctl --user status handoverd
journalctl --user -u handoverd --since today
```

- **Missing socket:** verify `handoverd.service` is active and `XDG_RUNTIME_DIR` is set, then restart the service.
- **Phone won't reconnect:** confirm the peer is still listed in `handoverctl native peers` and reachable over LAN/Tailscale; re-pair after revoking or reinstalling the Android app.
- **Stale messages state:** run `handoverctl messages sync ACCOUNT`.

## Generated artifacts

Man pages (`docs/man/handoverctl.1`, `docs/man/handoverd.8`) and shell completions (`completions/`) are generated from `clap` definitions. Regenerate with:

```sh
cargo run -p handoverctl --bin handoverctl-gen -- <out-dir>
```

Copy the generated files over `docs/man/` and `completions/`. The test suite fails if checked-in artifacts diverge.
