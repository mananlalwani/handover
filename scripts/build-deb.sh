#!/bin/sh
# Build an amd64 Debian package from a packed Handover Linux release tarball.
# Usage: ./scripts/build-deb.sh dist/handover-0.5.1-x86_64-unknown-linux-gnu.tar.gz [out-dir]
set -eu

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
	echo "Usage: $0 <linux-release-tarball> [output-dir]" >&2
	exit 2
fi

ARCHIVE="$1"
OUT_DIR="${2:-$(dirname "$ARCHIVE")}"
if [ ! -f "$ARCHIVE" ]; then
	echo "Archive not found: $ARCHIVE" >&2
	exit 1
fi

command -v dpkg-deb >/dev/null 2>&1 || {
	echo "dpkg-deb is required to build a .deb package." >&2
	exit 1
}

ROOT="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
VERSION="$(awk -F '"' '/^version = / { print $2; exit }' "$ROOT/handoverd/Cargo.toml")"
if [ -z "$VERSION" ]; then
	echo "Could not read version from handoverd/Cargo.toml" >&2
	exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/handover-deb.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT INT TERM

UNPACK="$TMP/unpack"
PKG="$TMP/pkg"
mkdir -p "$UNPACK" "$PKG/DEBIAN"
tar -xzf "$ARCHIVE" -C "$UNPACK" --strip-components=1

install -d \
	"$PKG/usr/bin" \
	"$PKG/usr/lib/systemd/user" \
	"$PKG/usr/share/applications" \
	"$PKG/usr/share/man/man1" \
	"$PKG/usr/share/man/man8" \
	"$PKG/usr/share/bash-completion/completions" \
	"$PKG/usr/share/zsh/vendor-completions" \
	"$PKG/usr/share/fish/vendor_completions.d" \
	"$PKG/usr/share/handover/google-messages/tools" \
	"$PKG/usr/share/doc/handover"

install -Dm755 "$UNPACK/bin/handoverd" "$PKG/usr/bin/handoverd"
install -Dm755 "$UNPACK/bin/handover-control" "$PKG/usr/bin/handover-control"
ln -sf handover-control "$PKG/usr/bin/handover-messages"
install -Dm755 "$UNPACK/bin/handoverctl" "$PKG/usr/bin/handoverctl"
install -Dm755 "$UNPACK/bin/handover-google-messages-auth-probe" "$PKG/usr/bin/handover-google-messages-auth-probe"
install -Dm755 "$UNPACK/bin/handover-google-messages-setup" "$PKG/usr/bin/handover-google-messages-setup"
install -Dm755 "$UNPACK/bin/handover-gui" "$PKG/usr/bin/handover-gui"
printf '%s\n' '/usr/share' > "$PKG/usr/bin/handover-gui.data-home"

install -Dm644 "$UNPACK/share/handover/google-messages/tools/"*.py "$PKG/usr/share/handover/google-messages/tools/"
install -Dm644 "$UNPACK/share/applications/"*.desktop "$PKG/usr/share/applications/"
for menu in handover-send.desktop handover-capture.desktop handover-markup.desktop; do
	if [ -f "$UNPACK/share/kio/servicemenus/$menu" ]; then
		install -Dm644 "$UNPACK/share/kio/servicemenus/$menu" "$PKG/usr/share/kio/servicemenus/$menu"
	fi
done
for action in handover-send.nemo_action handover-scan.nemo_action handover-markup.nemo_action; do
	if [ -f "$UNPACK/share/nemo/actions/$action" ]; then
		install -Dm644 "$UNPACK/share/nemo/actions/$action" "$PKG/usr/share/nemo/actions/$action"
	fi
done
install -Dm644 "$UNPACK/share/man/man1/handoverctl.1" "$PKG/usr/share/man/man1/handoverctl.1"
install -Dm644 "$UNPACK/share/man/man8/handoverd.8" "$PKG/usr/share/man/man8/handoverd.8"
install -Dm644 "$UNPACK/share/bash-completion/completions/handoverctl" "$PKG/usr/share/bash-completion/completions/handoverctl"
install -Dm644 "$UNPACK/share/zsh/site-functions/_handoverctl" "$PKG/usr/share/zsh/vendor-completions/_handoverctl"
install -Dm644 "$UNPACK/share/fish/vendor_completions.d/handoverctl.fish" "$PKG/usr/share/fish/vendor_completions.d/handoverctl.fish"
"$UNPACK/install-service-unit.sh" "$UNPACK/share/systemd/user/handoverd.service" \
	"$PKG/usr/lib/systemd/user/handoverd.service" "/usr/bin/handoverd"
install -Dm644 "$UNPACK/share/licenses/handover/LICENSE" "$PKG/usr/share/doc/handover/copyright"
install -Dm644 "$UNPACK/share/licenses/handover/ukey2/LICENSE" "$PKG/usr/share/doc/handover/ukey2-LICENSE"

INSTALLED_SIZE="$(du -sk "$PKG/usr" | awk '{print $1}')"
cat > "$PKG/DEBIAN/control" <<EOF
Package: handover
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: amd64
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6, libssl3t64 | libssl3, libgtk-4-1, libadwaita-1-0, dbus-user-session | dbus-x11
Recommends: pulseaudio-utils, playerctl, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, python3
Maintainer: Handover contributors <https://github.com/mananlalwani/handover>
Homepage: https://github.com/mananlalwani/handover
Description: Connect your Android phone directly to your Linux desktop
 Handover connects an Android phone to a Linux desktop over LAN or Tailscale
 for file and clipboard sharing, notifications, media controls, calls,
 contacts, laptop audio, remote desktop, and Google Messages.
EOF

cat > "$PKG/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
	echo "Handover installed. Enable and start the user daemon with:"
	echo "  systemctl --user daemon-reload && systemctl --user enable --now handoverd.service"
fi
EOF
chmod 0755 "$PKG/DEBIAN/postinst"

mkdir -p "$OUT_DIR"
OUT_DEB="$OUT_DIR/handover_${VERSION}_amd64.deb"
dpkg-deb --root-owner-group --build "$PKG" "$OUT_DEB"
echo "Wrote $OUT_DEB"
