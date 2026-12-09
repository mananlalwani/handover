# Handover

Handover connects your Android phone directly to your Linux desktop over your local network or Tailscale — no cloud account or relay server required.

## What it does

- **Files & links:** Send files and web links in either direction, including directly from Android's Share menu (**Send to PC**).
- **Clipboard:** Share clipboard text between your phone and desktop on demand, or opt in to background clipboard sync.
- **Notifications & media:** See phone notifications on your Linux desktop and control your phone's media playback from your PC.
- **Calls, contacts & messages:** Browse contacts and recent calls, and read or reply to SMS/RCS conversations with optional Google Messages integration.
- **Laptop audio:** Stream your laptop's audio to your phone with low latency, including an opt-in mode during phone calls.
- **Remote desktop & controls:** View and control your Linux screen from your phone (or view your phone screen on Linux), use your phone as a touchpad, keyboard, or presentation remote, and trigger confirmed sleep or power-off actions.

Handover is pre-1.0. Some features depend on Android permissions or phone hardware; see [Known limitations](docs/KNOWN_LIMITATIONS.md).

## Install

### Linux

Download the Linux archive and `SHA256SUMS` from [Releases](https://github.com/mananlalwani/handover/releases), unpack the archive, and run:

```sh
./install.sh
```

Or build from source:

```sh
git clone https://github.com/mananlalwani/handover.git
cd handover
make install-user
```

On Arch Linux, you can install a system package instead:

```sh
cd packaging/arch/handover-git
makepkg -si
```

### Android and pairing

1. Install the signed APK from [Releases](https://github.com/mananlalwani/handover/releases).
2. Open **Handover** on both your phone and your Linux desktop while both devices are on the same network or Tailscale.
3. Pair by scanning the QR code or selecting your nearby computer, and confirm the 8-digit verification code matches on both screens.
4. Grant the Android permissions for the features you want to use.

If your computer isn't discovered automatically, enter its IP address or Tailscale name in the Android app.

### Verify downloads

Release assets include `SHA256SUMS` and GitHub build provenance attestations:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify handover-VERSION-x86_64-unknown-linux-gnu.tar.gz \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
gh attestation verify handover-android-VERSION.apk \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
```

## Apps and CLI

- **Handover** (`handover-control`): Desktop app for pairing, transfers, audio, remote desktop, calls, and device controls.
- **Handover Messages** (`handover-messages`): Desktop app for SMS/RCS conversations, search, drafts, and replies.
- **Command line** (`handoverctl`): Terminal control and scripting for devices, transfers, clipboard, audio, and notifications (`man handoverctl` for details).

## Documentation

- [User guide](docs/user-guide.md) — setup, Android permissions, Google Messages, troubleshooting, and uninstall
- [Control center guide](docs/control-center.md) & [Messages guide](docs/messages-app.md)
- [Laptop audio guide](docs/laptop-audio.md)
- [CLI reference](docs/cli/handoverctl.md)
- [Contributing](CONTRIBUTING.md) & [Design](DESIGN.md)

## Support and license

Report bugs on [GitHub Issues](https://github.com/mananlalwani/handover/issues). For security issues, follow [SECURITY.md](SECURITY.md).

Licensed under [MIT](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party notices.
