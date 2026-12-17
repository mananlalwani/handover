#!/bin/sh
# Install a packed Handover prefix (bin/, share/) into the user profile.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
PREFIX="${PREFIX:-$HOME/.local}"
USER_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export XDG_RUNTIME_DIR
SETUP_INSTALL=yes
for argument in "$@"; do
	case "$argument" in
		--with-google-messages-setup) SETUP_INSTALL=yes ;;
		--without-google-messages-setup) SETUP_INSTALL=no ;;
		--help)
			echo 'Usage: install.sh [--with-google-messages-setup | --without-google-messages-setup]'
			echo 'Google Messages setup is included by default (uses Python 3 and an installed Chromium browser).'
			exit 0 ;;
		*) echo "Unknown installation option: $argument" >&2; exit 2 ;;
	esac
done

install -Dm755 "$ROOT/bin/handoverd" "$PREFIX/bin/handoverd"
install -Dm755 "$ROOT/bin/handover-control" "$PREFIX/bin/handover-control"
ln -sf handover-control "$PREFIX/bin/handover-messages"
install -Dm755 "$ROOT/bin/handoverctl" "$PREFIX/bin/handoverctl"
install -Dm755 "$ROOT/bin/handover-google-messages-auth-probe" \
	"$PREFIX/bin/handover-google-messages-auth-probe"
install -Dm755 "$ROOT/bin/handover-gui" "$PREFIX/bin/handover-gui"
if test "$SETUP_INSTALL" = yes; then
	install -Dm755 "$ROOT/bin/handover-google-messages-setup" "$PREFIX/bin/handover-google-messages-setup"
	install -d "$USER_DATA_HOME/handover/google-messages/tools"
	install -Dm644 "$ROOT/share/handover/google-messages/tools/setup_google_messages.py" \
		"$ROOT/share/handover/google-messages/tools/chromium_login_probe.py" \
		"$ROOT/share/handover/google-messages/tools/chromium_auth_capture.py" \
		"$ROOT/share/handover/google-messages/tools/chromium_browsers.py" \
		"$USER_DATA_HOME/handover/google-messages/tools/"
fi
printf '%s\n' "$USER_DATA_HOME" > "$PREFIX/bin/handover-gui.data-home"
install -Dm644 "$ROOT/share/applications/handover.desktop" \
	"$USER_DATA_HOME/applications/handover.desktop"
install -Dm644 "$ROOT/share/applications/handover-send.desktop" \
	"$USER_DATA_HOME/applications/handover-send.desktop"
install -Dm644 "$ROOT/share/applications/handover-messages.desktop" \
	"$USER_DATA_HOME/applications/handover-messages.desktop"
for menu in handover-send.desktop handover-capture.desktop handover-markup.desktop; do
	if test -f "$ROOT/share/kio/servicemenus/$menu"; then
		install -Dm644 "$ROOT/share/kio/servicemenus/$menu" \
			"$USER_DATA_HOME/kio/servicemenus/$menu"
	fi
done
for script in "Send to Phone" "Scan document from Phone" "Mark up on Phone"; do
	if test -f "$ROOT/share/nautilus/scripts/$script"; then
		install -Dm755 "$ROOT/share/nautilus/scripts/$script" \
			"$USER_DATA_HOME/nautilus/scripts/$script"
	fi
done
for action in handover-send.nemo_action handover-scan.nemo_action handover-markup.nemo_action; do
	if test -f "$ROOT/share/nemo/actions/$action"; then
		install -Dm644 "$ROOT/share/nemo/actions/$action" \
			"$USER_DATA_HOME/nemo/actions/$action"
	fi
done
install -Dm644 "$ROOT/share/man/man1/handoverctl.1" "$PREFIX/share/man/man1/handoverctl.1"
install -Dm644 "$ROOT/share/man/man8/handoverd.8" "$PREFIX/share/man/man8/handoverd.8"
install -Dm644 "$ROOT/share/bash-completion/completions/handoverctl" \
	"$USER_DATA_HOME/bash-completion/completions/handoverctl"
install -Dm644 "$ROOT/share/zsh/site-functions/_handoverctl" \
	"$USER_DATA_HOME/zsh/site-functions/_handoverctl"
install -Dm644 "$ROOT/share/fish/vendor_completions.d/handoverctl.fish" \
	"$USER_DATA_HOME/fish/vendor_completions.d/handoverctl.fish"
"$ROOT/install-service-unit.sh" "$ROOT/share/systemd/user/handoverd.service" \
	"$USER_DATA_HOME/systemd/user/handoverd.service" "$PREFIX/bin/handoverd"
install -Dm644 "$ROOT/share/licenses/handover/LICENSE" \
	"$PREFIX/share/licenses/handover/LICENSE"
install -Dm644 "$ROOT/share/licenses/handover/ukey2/LICENSE" \
	"$PREFIX/share/licenses/handover/ukey2/LICENSE"
install -Dm644 "$ROOT/share/licenses/handover/ukey2/README.md" \
	"$PREFIX/share/licenses/handover/ukey2/README.md"

systemctl --user daemon-reload
systemctl --user reenable handoverd.service
systemctl --user restart handoverd.service

attempt=1
while test "$attempt" -le 20; do
	if test -S "$XDG_RUNTIME_DIR/handover/handoverd.sock" && \
		timeout 1 "$PREFIX/bin/handoverctl" devices >/dev/null 2>&1; then
		exit 0
	fi
	sleep 0.1
	attempt=$((attempt + 1))
done

echo "handoverd did not respond over IPC; check: systemctl --user status handoverd" >&2
exit 1
