# `handoverctl` command reference

`handoverctl` is the command-line client for `handoverd`.

- **`DEVICE`**: unique device name or stable device ID (ambiguous names are rejected).
- **Acceptance vs. completion**: commands report daemon acceptance; watch `handoverctl monitor` for later device results.
- **Socket**: requires `handoverd` on `$XDG_RUNTIME_DIR/handover/handoverd.sock` (except `--help` and `--version`).
- **Exit status**: `0` on success, `1` on error.

Related pages: [Native pairing & phone commands](native.md) · [Messaging](messages.md) · [Sharing, clipboard & desktop](sharing-clipboard.md) · [Daemon operations](operations.md) · [Man page source](../man/handoverctl.1)

Run `handoverctl --help` or `handoverctl <command> --help` for full syntax.

## `devices` / `notifications` / `calls`

```sh
handoverctl devices
handoverctl notifications
handoverctl calls DEVICE
```

Print known devices (name, connection/pairing state, battery), active remote notifications, or current call phase and available controls for one device.

## `contacts`

```sh
handoverctl contacts list
handoverctl contacts sync DEVICE
```

`list` prints the daemon's latest contacts snapshot; `sync` requests a fresh snapshot from the phone.

## `media`

```sh
handoverctl media
handoverctl media play|pause|play-pause|next|previous SESSION
```

Lists active phone media sessions or sends a playback action. `SESSION` is `DEVICE:PLAYER`, or an unambiguous player ID or app name.

## `audio`

```sh
handoverctl audio controls
handoverctl audio start DEVICE
handoverctl audio stop DEVICE
handoverctl audio profile DEVICE balanced|music|low-delay
handoverctl audio status
```

`controls` shows observed laptop apps, players, and shared routing settings. `status` prints stream state, intent, profile, reconnect count, failure, and network diagnostics (RTT and jitter-buffer delay do not include Bluetooth or DAC latency).

## `remote`

```sh
handoverctl remote view DEVICE
handoverctl remote status
handoverctl remote stop DEVICE SESSION_ID
```

Starts read-only phone-to-Linux screen viewing (requires GStreamer RTP/VP8 plugins and approval on the phone), shows active sessions, or stops one.

## `monitor`

```sh
handoverctl monitor
```

Subscribes to daemon events until `Ctrl-C`, reconnecting automatically if `handoverd` restarts.
