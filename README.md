# Handover

Handover connects an Android phone to a Linux desktop. It shares files, links,
and clipboard contents, shows phone notifications, controls media playback,
and exposes calls and contacts. The Android app also provides presentation,
pointer, keyboard, and Linux volume controls.

`handoverd` runs in the background. Use `handoverctl` in a terminal, the native
control center or Messages app, or the included Quickshell reference client.
The Android app connects directly to the native Linux backend.

Handover is pre-1.0. Some features need Android permissions or depend on the
phone model. The IPC contract is still experimental. See the [known
limitations](docs/KNOWN_LIMITATIONS.md) for current gaps.

## Documentation

- Using Handover: start with installation below, then the [user guide](docs/user-guide.md)
  for app guides, permissions, troubleshooting, and removal.
- Contributing: use [Contributing](CONTRIBUTING.md) for build setup, automated
  checks, Dev installs, and releases, and [Design](DESIGN.md) for architecture.
- Working as a coding agent: use [Change context](CONTRIBUTING.md#change-context)
  to find the contracts and source owners for the change, then run the affected
  [automated checks](CONTRIBUTING.md#verification).

## Install

### Linux

Download the Linux tarball and `SHA256SUMS` from
[Releases](https://github.com/mananlalwani/handover/releases). Check the archive
and its GitHub provenance attestation using [Verify downloads](#verify-downloads),
then unpack it and run `./install.sh` from the extracted directory. Release builds
target x86_64 Linux with glibc and are built on Ubuntu 24.04.
They use the system OpenSSL 3 libraries. The native Messages app also needs
GTK 4.10 or newer and libadwaita 1.4 or newer. Locally built tarballs inherit their
builder's library requirements, which `BUILD.txt` records.

Remote desktop needs GStreamer with the base and good plugins. Sharing a Linux
screen also needs Wayland, PipeWire, and a working desktop screen-capture portal.
Each session requires approval on the device sharing its screen.

The installer copies binaries to `~/.local/bin` and starts `handoverd` as a
systemd user service. Add `~/.local/bin` to your shell's `PATH`, then check:

```sh
systemctl --user status handoverd
handoverctl devices
```

Set `PREFIX` to choose a different binary directory, such as
`PREFIX="$HOME/apps/handover" ./install.sh`. The generated services use that
prefix. Assets and service units follow `XDG_DATA_HOME`, which defaults to
`~/.local/share`. Installation succeeds after the daemon answers an IPC request.

To build from source, install Rust, a C/C++ toolchain, CMake, pkg-config, and
OpenSSL, GTK4, and libadwaita development headers, then run:

```sh
git clone https://github.com/mananlalwani/handover.git
cd handover
make install-user
# Optional Google Messages sign-in using an installed Chromium browser:
make install-user GOOGLE_MESSAGES_SETUP=1
```

On Arch Linux, you can build a system package from the clone instead:

```sh
cd packaging/arch/handover-git
makepkg -si
systemctl --user enable --now handoverd.service
```

If you previously used `make install-user`, follow the
[Arch installation guide](packaging/arch/README.md) to switch installations.

### Development builds

For isolated Dev installs and updates, follow
[Development builds](CONTRIBUTING.md#development-builds).

### Verify downloads

Release assets include `SHA256SUMS` and a GitHub build provenance attestation
for the Linux archive and Android APK. After downloading an artifact and
`SHA256SUMS`, verify both from the directory containing them with GitHub CLI
installed and authenticated:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify handover-VERSION-x86_64-unknown-linux-gnu.tar.gz \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
gh attestation verify handover-android-VERSION.apk \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
```

Replace `VERSION` with the release version. The checksum catches file changes;
the attestation command verifies that GitHub recorded the archive as an output
of this repository's workflow.

### Android and pairing

Install the signed Android APK from [Releases](https://github.com/mananlalwani/handover/releases),
or follow the [build instructions](CONTRIBUTING.md) for a local debug build.
Open Handover on the phone and enable the connection while the phone and
computer can reach each other. The Updates page checks GitHub for later signed
releases and verifies the downloaded APK before asking Android to install it.

APKs from v0.3.2 and earlier used changing debug signing keys. To switch to
signed releases, uninstall the old app, install the new APK, and pair again.
Android cannot install an APK signed with a different key over the old app.

On Linux, list pending pairing requests:

```sh
handoverctl native pending
```

Compare the eight-digit code shown on Linux with the code on the phone. Approve
the request only when they match:

```sh
handoverctl native pair <pending-id> <eight-digit-code>
handoverctl devices
```

If discovery does not find the computer, enter its IP address or MagicDNS name
in the Android app. The default port is `24837`, or `24838` in Dev builds; an
explicit `host:port` works too. Both devices must have Tailscale connected, and
tailnet permissions and the desktop firewall must allow the connection.

Android retains up to 16 address hints for the paired computer, including QR,
manual, and discovered addresses. Add a Tailscale address through Manual
connection while paired to keep it alongside the LAN address. Reconnects try
the last successful address first and fall back to other saved addresses.
Hostnames are resolved on each attempt using Android's DNS resolver. Network
changes wake retries; a healthy connection stays in place. Unpairing clears
all saved addresses. Every connection still authenticates the paired identity.

While the Handover service runs, Android watches VPNs using Tailscale's address
ranges. If an observed VPN disappears for three seconds, Handover posts a
"VPN connection lost" notification. Returning VPN connectivity clears it. This
observes Android's network state, not Tailscale login state or desktop
reachability. Other VPNs using the shared `100.64.0.0/10` range can also trigger
it. Enable Handover notifications and its Network alerts channel to see alerts.
Grant the Android permissions for the capabilities you want to use.

### Send from Android to PC

In another app, choose Share, then Send to PC, and confirm the paired computer.
The phone must be connected. You can share an HTTP(S) link or up to 32 files,
with a 100 MiB limit per file. Files arrive in your desktop Downloads directory
under `Handover/YYYY-MM-DD_HH-MM-SS/`, using the PC's local date and time. Original
filenames are preserved; simultaneous transfers get a numbered folder suffix.
Check Handover's transfer history for results.
Plain text without a web link is not supported by this action.

### Native control center

Launch `handover-control` or **Handover** for device tasks, pairing, and transfers.
`handover-gui` prefers it; `--qml` opens the reference client. See the
[control center guide](docs/control-center.md).

### Native Messages app

Launch `handover-messages` or **Handover Messages** for conversations, saved-message
search, drafts, and replies. See the [Messages guide](docs/messages-app.md).

### Optional desktop interface

Enable `handover-desktop` for desktop phone/message alerts and MPRIS media
controls, without Quickshell. It is off by default:

```sh
systemctl --user enable --now handover-desktop.service
```

Startup and recovery snapshots stay silent. Notification actions come from the
phone; Dismiss requires a clearable notification. Closing a desktop popup does
not dismiss it on the phone. Inline replies are unsupported; message actions open
the native Messages app. The bridge tracks up to 512 notifications.

MPRIS exports up to 32 sessions and remembers 64 devices. Unknown playback state
is omitted. Only phone-advertised Play, Pause, Play/Pause, Next, and Previous
controls are exported; seeking and volume are unavailable. Position is the latest phone report.
Commands confirm acceptance only and never retry automatically. Media works
without a desktop notification service.

Use `playerctl --list-all` to find players, then, for example,
`playerctl --player=handover.player1 play-pause`. Names may change on reconnect.

With Quickshell installed, launch the reference client:

```sh
quickshell --path ~/.local/share/handover/quickshell/example.qml
```

For an Arch package installation, use
`/usr/share/handover/quickshell/example.qml`. The [Quickshell
guide](quickshell/README.md) documents its views and QML API.

## Everyday use

Replace `"Phone"` with a device name or ID from `handoverctl devices`.

```sh
handoverctl devices
handoverctl notifications
handoverctl media
handoverctl audio start "Phone"
handoverctl audio stop "Phone"
handoverctl send-url "Phone" https://example.com
handoverctl send-file "Phone" ./photo.jpg
handoverctl clipboard "Phone" "Text to copy to the phone"
handoverctl notify "Phone" app title body
handoverctl monitor
```

The [laptop audio guide](docs/laptop-audio.md) covers phone playback,
dependencies, and latency limits.

To send the current Wayland clipboard, run `handoverctl clipboard "Phone"`
without a text argument. For the other direction, use "Send current clipboard
to Linux" in the Android app. Background clipboard mirroring is an opt-in
Android setting and is off by default.

A successful command means the backend accepted the request. When available,
completion and state updates appear in `handoverctl monitor`.

The [user guide](docs/user-guide.md) covers setup, permissions, troubleshooting,
and removal. The [CLI reference](docs/cli/handoverctl.md) is also available as
`man handoverctl` after installation.

## Optional integrations

Google Messages SMS/RCS uses the bundled native MIT helper and requires Google's
service and phone app. Optional setup needs Python 3 and an installed Chromium
browser. Install with `./install.sh --with-google-messages-setup`; credentials
stay in the helper and desktop credential store. See [setup](docs/user-guide.md#google-messages).

## Development and support

See [Contributing](CONTRIBUTING.md) for build and test instructions,
[Design](DESIGN.md) for the architecture, the [desktop IPC contract](docs/ipc.md)
for client integration, and the [Roadmap](ROADMAP.md) for planned work.

Report bugs through [GitHub Issues](https://github.com/mananlalwani/handover/issues).
For security vulnerabilities, follow [SECURITY.md](SECURITY.md) and use private
reporting.

Handover's original code is licensed under [MIT](LICENSE). Included UKEY2 code
retains Apache-2.0 licensing; see [third-party notices](THIRD_PARTY_NOTICES.md).
