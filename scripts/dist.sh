#!/bin/sh
# Build a user-install tarball matching make install-user.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"

VERSION="${HANDOVER_VERSION:-}"
if test -z "$VERSION"; then
	VERSION=$(awk -F '"' '/^version = / { print $2; exit }' handoverd/Cargo.toml)
fi
HOST=$(rustc -vV | awk '/^host: / { print $2; exit }')
SOURCE_COMMIT=$(git rev-parse --verify HEAD 2>/dev/null || printf 'unavailable')
SOURCE_STATE=unavailable
if test "$SOURCE_COMMIT" != unavailable; then
	SOURCE_STATE=clean
	if test -n "$(git status --porcelain --untracked-files=normal)"; then
		SOURCE_STATE=modified
	fi
fi
STAGE="handover-${VERSION}-${HOST}"
OUT_DIR="${ROOT}/dist"
STAGE_DIR="${OUT_DIR}/${STAGE}"

cargo build --release --locked -p handoverd -p handover-control -p handoverctl -p handover-google-messages

rm -rf "$STAGE_DIR"
mkdir -p \
	"$STAGE_DIR/bin" \
	"$STAGE_DIR/share/man/man1" \
	"$STAGE_DIR/share/man/man8" \
	"$STAGE_DIR/share/bash-completion/completions" \
	"$STAGE_DIR/share/zsh/site-functions" \
	"$STAGE_DIR/share/fish/vendor_completions.d" \
	"$STAGE_DIR/share/applications" \
	"$STAGE_DIR/share/kio/servicemenus" \
	"$STAGE_DIR/share/nautilus/scripts" \
	"$STAGE_DIR/share/nemo/actions" \
	"$STAGE_DIR/share/licenses/handover/ukey2" \
	"$STAGE_DIR/share/systemd/user" \
	"$STAGE_DIR/share/handover/google-messages/tools"

install -Dm755 target/release/handoverd "$STAGE_DIR/bin/handoverd"
install -Dm755 target/release/handover-control "$STAGE_DIR/bin/handover-control"
ln -sf handover-control "$STAGE_DIR/bin/handover-messages"
install -Dm755 target/release/handoverctl "$STAGE_DIR/bin/handoverctl"
install -Dm755 target/release/handover-google-messages-auth-probe \
	"$STAGE_DIR/bin/handover-google-messages-auth-probe"
install -Dm755 scripts/handover-gui "$STAGE_DIR/bin/handover-gui"
install -Dm755 scripts/handover-google-messages-setup "$STAGE_DIR/bin/handover-google-messages-setup"
install -Dm644 google-messages/tools/setup_google_messages.py \
	google-messages/tools/chromium_login_probe.py google-messages/tools/chromium_auth_capture.py \
	google-messages/tools/chromium_browsers.py "$STAGE_DIR/share/handover/google-messages/tools/"
if command -v strip >/dev/null 2>&1; then
	strip "$STAGE_DIR/bin/handoverd" \
		"$STAGE_DIR/bin/handoverctl" "$STAGE_DIR/bin/handover-control" \
		"$STAGE_DIR/bin/handover-google-messages-auth-probe" || true
fi

install -Dm644 docs/man/handoverctl.1 "$STAGE_DIR/share/man/man1/handoverctl.1"
install -Dm644 docs/man/handoverd.8 "$STAGE_DIR/share/man/man8/handoverd.8"
install -Dm644 completions/handoverctl.bash \
	"$STAGE_DIR/share/bash-completion/completions/handoverctl"
install -Dm644 completions/_handoverctl \
	"$STAGE_DIR/share/zsh/site-functions/_handoverctl"
install -Dm644 completions/handoverctl.fish \
	"$STAGE_DIR/share/fish/vendor_completions.d/handoverctl.fish"
install -Dm644 packaging/systemd/handoverd.local.service \
	"$STAGE_DIR/share/systemd/user/handoverd.service"
install -Dm644 packaging/handover.desktop \
	"$STAGE_DIR/share/applications/handover.desktop"
install -Dm644 packaging/handover-send.desktop \
	"$STAGE_DIR/share/applications/handover-send.desktop"
install -Dm644 packaging/handover-messages.desktop \
	"$STAGE_DIR/share/applications/handover-messages.desktop"
install -Dm644 packaging/file-managers/handover-send.desktop \
	"$STAGE_DIR/share/kio/servicemenus/handover-send.desktop"
install -Dm644 packaging/file-managers/handover-capture.desktop \
	"$STAGE_DIR/share/kio/servicemenus/handover-capture.desktop"
install -Dm644 packaging/file-managers/handover-markup.desktop \
	"$STAGE_DIR/share/kio/servicemenus/handover-markup.desktop"
install -Dm755 packaging/file-managers/nautilus-send-to-phone \
	"$STAGE_DIR/share/nautilus/scripts/Send to Phone"
install -Dm755 packaging/file-managers/nautilus-scan-from-phone \
	"$STAGE_DIR/share/nautilus/scripts/Scan document from Phone"
install -Dm755 packaging/file-managers/nautilus-markup-on-phone \
	"$STAGE_DIR/share/nautilus/scripts/Mark up on Phone"
install -Dm644 packaging/file-managers/handover-send.nemo_action \
	"$STAGE_DIR/share/nemo/actions/handover-send.nemo_action"
install -Dm644 packaging/file-managers/handover-scan.nemo_action \
	"$STAGE_DIR/share/nemo/actions/handover-scan.nemo_action"
install -Dm644 packaging/file-managers/handover-markup.nemo_action \
	"$STAGE_DIR/share/nemo/actions/handover-markup.nemo_action"
install -Dm755 scripts/install-from-dist.sh "$STAGE_DIR/install.sh"
install -Dm755 scripts/install-service-unit.sh "$STAGE_DIR/install-service-unit.sh"
install -Dm644 LICENSE "$STAGE_DIR/share/licenses/handover/LICENSE"
install -Dm644 third_party/ukey2/LICENSE \
	"$STAGE_DIR/share/licenses/handover/ukey2/LICENSE"
install -Dm644 third_party/ukey2/README.md \
	"$STAGE_DIR/share/licenses/handover/ukey2/README.md"

cat >"$STAGE_DIR/BUILD.txt" <<EOF
Handover ${VERSION}
Host triple: ${HOST}
Source commit: ${SOURCE_COMMIT}
Source tree: ${SOURCE_STATE}
Rust compiler: $(rustc --version)
Builder libc: $(getconf GNU_LIBC_VERSION)
Builder OpenSSL: $(pkg-config --modversion openssl)
Builder GTK: $(pkg-config --modversion gtk4)
Builder libadwaita: $(pkg-config --modversion libadwaita-1)
Built with: cargo build --release --locked -p handoverd -p handover-control -p handoverctl -p handover-google-messages
Runtime libraries come from the system. Inspect dependencies with: ldd bin/handoverd
GitHub tag builds use Ubuntu 24.04.

Install:
  tar xf ${STAGE}.tar.gz
  cd ${STAGE}
  ./install.sh
  # Optional Google Messages sign-in using an installed Chromium browser:
  ./install.sh --with-google-messages-setup

Binaries go to ~/.local/bin. Put that directory on PATH.
EOF

mkdir -p "$OUT_DIR"
tar -C "$OUT_DIR" -czf "${OUT_DIR}/${STAGE}.tar.gz" "$STAGE"
rm -rf "$STAGE_DIR"
echo "${OUT_DIR}/${STAGE}.tar.gz"
