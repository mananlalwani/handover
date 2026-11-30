# handoverctl command reference

`handoverctl` is the command line client for Handover. It connects to the
local `handoverd` daemon, reads a fresh snapshot, and sends commands. The
daemon owns authoritative state. The pages below document command arguments,
prerequisites, and what success means.

Conventions used below:

- DEVICE means a device name (when unique) or a device ID. IDs are stable.
  Names are matched exactly and rejected when two devices share a name.
- Accepted means the daemon or backend took the request. It does not mean
  the phone acted on it. Watch `handoverctl monitor` for the later result.
- Every command needs a running `handoverd` reachable over
  `$XDG_RUNTIME_DIR/handover/handoverd.sock`, except `--help` and
  `--version`. Without the socket, the command exits 1.
- Exit status is 0 on success and 1 on any error.

Related pages:

- [Native pairing and phone commands](native.md).
- [Messaging accounts and conversations](messages.md).
- [Sharing, clipboard, and desktop helpers](sharing-clipboard.md).
- [Daemon operation and generated artifacts](operations.md).
- [Installed man page source](../man/handoverctl.1).

## devices

```
handoverctl devices
```

Lists devices known to `handoverd`: name, connection state, pairing state,
and battery. No arguments.

## notifications

```
handoverctl notifications
```

Lists active remote notifications from the daemon snapshot: device, app,
and title. No arguments.

## contacts

```
handoverctl contacts list
handoverctl contacts sync DEVICE
```

`list` prints the latest contacts snapshot held by the daemon. `sync`
asks one native phone to send a fresh snapshot. The sync request is
accepted, not confirmed. Arrival of the snapshot is not reported by this
command.

## media

```
handoverctl media
handoverctl media play SESSION
handoverctl media pause SESSION
handoverctl media play-pause SESSION
handoverctl media next SESSION
handoverctl media previous SESSION
```

With no subcommand, prints current media sessions: session id, device,
app, playback state, title, and artist. With a subcommand, sends one
playback command. The command is accepted by the daemon. A change in
playback is not confirmed.

SESSION is `DEVICE:PLAYER`, or the player ID or application name when
only one session uses it. Ambiguous names are rejected with a hint to
use the session id.

## monitor

```
handoverctl monitor
```

Subscribes to daemon events. Prints the initial device and notification
counts, then prints each event until interrupted with Ctrl-C. When the
daemon is unavailable, prints the error and retries after a short delay.

## calls

```
handoverctl calls DEVICE
```

Prints current normalized call state for one device: call phase and
available controls. Prints a notice when no call state is attested for
the device.

## audio

```
handoverctl audio controls
handoverctl audio start DEVICE
handoverctl audio stop DEVICE
handoverctl audio profile DEVICE balanced|music|low-delay
handoverctl audio status
```

`controls` lists observed laptop apps, players, and shared routing settings.
Start, stop, and profile commands report acceptance. `status` prints the
daemon's stream state, enabled intent, profile, revision, reconnect count,
failure, and available sender or receiver measurements. Missing receiver
metrics are shown as unmeasured. RTT and jitter-buffer values describe the
network path; they do not measure end-to-end audio or Bluetooth output delay.

Run `handoverctl --help` for the complete command list and
`handoverctl COMMAND --help` for arguments.

## Remote screen viewing

```sh
handoverctl remote view "Phone"
handoverctl remote status
handoverctl remote stop "Phone" SESSION_ID
```

Screen viewing needs a compatible Android app, a Linux desktop session, and
GStreamer tools with the RTP and VP8 plugins. The phone asks for approval before
sharing. Closing the viewer or using Stop sharing on the phone ends the session.
This path is read-only phone-to-Linux viewing; it does not grant phone input control.
