# Known limitations

Handover is pre-1.0. Public interfaces may change.

## Devices and desktop

- **Contacts:** Sync supports up to 4,096 contacts (8 MiB) per generation. Failed or incomplete generations keep the last complete list.
- **Volume:** Phone volume controls require matching Android and Linux builds. Android may block ringtone changes under Do Not Disturb or on fixed-volume devices.
- **Desktop call audio:** Requires a Bluetooth-paired phone exposing a duplex HFP gateway profile, plus PipeWire, `pactl`, `pw-loopback`, `pw-dump`, and BlueZ.
- **Phone downloads:** Supports files up to 8 GiB, folders up to 10,000 entries, and 16 GiB of reserved partial data. Interrupted downloads require an explicit **Resume**. Linux-to-phone sends are capped at 100 MiB per file. Private app data and protected system files are inaccessible.
- **MPRIS media bridge:** Exports sessions with a known playback state and phone-advertised Play, Pause, Play/Pause, Next, and Previous controls. Seeking is unavailable, and playback position reflects the latest phone report.
- **Clipboard:** Android restricts background clipboard reads; use the in-app **Send current clipboard to Linux** action when background mirroring is off or unavailable.
- **Discovery & VPN alerts:** Automatic discovery requires multicast reachability; enter an IP or Tailscale MagicDNS name otherwise. VPN-loss alerts watch Android VPN interfaces using `100.64.0.0/10` and cannot verify Tailscale login state or desktop reachability.
- **Messages app:** Does not support creating new conversations, deleting messages, or sending typing indicators. Inline audio/video depends on system GTK media codecs, and the media browser shows locally cached files only.
- **IPC:** Unix-socket IPC uses protocol 1 (experimental for external clients) with a 16 MiB limit per JSON line. See [docs/ipc.md](ipc.md).

## Google Messages

- Requires Google Messages on your phone and Google's service (not direct carrier RCS).
- Incoming typing indicators work only for direct RCS conversations with a single configured RCS SIM and an exact known sender match.
- Local message history and media caches are bounded and do not mirror the full provider history.

## Packaging

- Release tarballs, source builds, and [Arch PKGBUILDs](../packaging/arch/README.md) are available (not published to the AUR).
- Optional browser setup requires Python 3 and an installed Chromium browser, and depends on Google's sign-in flow.
