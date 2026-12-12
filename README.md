# Handover

Handover connects your Android phone directly to your Linux desktop over your local network or Tailscale — no cloud account or relay server required.

## What it does

- **Files & links:** Send files and web links in either direction, including directly from Android's Share menu (**Send to PC**).
- **Clipboard:** Share clipboard text between your phone and desktop on demand, or opt in to background clipboard sync.
- **Notifications & media:** See phone notifications on your Linux desktop and control your phone's media playback from your PC.
- **Calls, contacts & messages:** Browse contacts and recent call activity observed while connected, and read or reply to SMS/RCS conversations with optional Google Messages integration.
- **Laptop audio:** Stream your laptop's audio to your phone with low latency, including an opt-in mode during phone calls.
- **Remote desktop & controls:** View and control your Linux screen from your phone (or view your phone screen on Linux), use your phone as a touchpad, keyboard, or presentation remote, and trigger confirmed sleep or power-off actions.

Handover is pre-1.0. Some features depend on Android permissions or phone hardware; see [Known limitations](docs/user-guide.md#known-limitations).

## Install

### Linux

Use an authenticated GitHub CLI (`gh auth login`) with attestation support. The following commands verify the published 0.5.3 archive against its release commit before running the bundled installer.

```sh
(
  set -eu
  repo=mananlalwani/handover
  archive=handover-0.5.3-x86_64-unknown-linux-gnu.tar.gz
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cd "$work"
  gh release download v0.5.3 --repo "$repo" --pattern "$archive" --pattern SHA256SUMS
  sha256sum --check --ignore-missing SHA256SUMS
  gh attestation verify "$archive" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/release.yml" \
    --source-ref refs/tags/v0.5.3 --source-digest 40ebd973fac6b68f6b825f5250e73a2a70f0bea7
  tar -xzf "$archive"
  cd "${archive%.tar.gz}"
  sh install.sh
)
```

#### Debian or Ubuntu (`amd64`)

This installs the 0.5.3 package. It checks the published SHA-256 checksum and GitHub build attestation for tag `v0.5.3` at commit `40ebd973fac6b68f6b825f5250e73a2a70f0bea7`. `apt` runs only after both checks pass.

```sh
(
  set -eu
  repo=mananlalwani/handover
  package=handover_0.5.3_amd64.deb
  test "$(dpkg --print-architecture)" = amd64
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  gh release download v0.5.3 --repo "$repo" --pattern "$package" --pattern SHA256SUMS --dir "$work"
  cd "$work"
  sha256sum --check --ignore-missing SHA256SUMS
  gh attestation verify "$package" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/release.yml" \
    --source-ref refs/tags/v0.5.3 --source-digest 40ebd973fac6b68f6b825f5250e73a2a70f0bea7
  sudo apt install "./$package"
)
```

#### Standalone Linux installer

For releases that include a standalone installer, verify it before running it. The installer checks the archive checksum and provenance for the same tag. This command stops if the latest release lacks the installer.

```sh
(
  set -eu
  repo=mananlalwani/handover
  tag=$(gh release view --repo "$repo" --json tagName --jq .tagName)
  installer="handover-install-${tag#v}.sh"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cd "$work"
  gh release download "$tag" --repo "$repo" --pattern "$installer" --pattern SHA256SUMS
  sha256sum --check --ignore-missing SHA256SUMS
  gh attestation verify "$installer" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/release.yml" --source-ref "refs/tags/$tag"
  HANDOVER_VERSION="$tag" sh "$installer"
)
```

Or install from source:

- **Arch Linux:** `cd packaging/arch/handover-git && makepkg -si`.
- **From source:** `git clone https://github.com/mananlalwani/handover.git && cd handover && make install-user`.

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

- [User guide](docs/user-guide.md) — setup, features, Google Messages, daemon options, troubleshooting, and uninstall
- [Contributing](CONTRIBUTING.md) & [Design](DESIGN.md)
- [IPC contract](docs/ipc.md)

## Support and license

Report bugs on [GitHub Issues](https://github.com/mananlalwani/handover/issues). For security issues, follow [SECURITY.md](SECURITY.md).

Licensed under [MIT](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party notices.
