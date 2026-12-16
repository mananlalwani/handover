PREFIX := $(HOME)/.local
DESTDIR :=
USER_DATA_HOME := $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
USER_UNIT_DIR := $(DESTDIR)$(USER_DATA_HOME)/systemd/user
UNIT_SRC := packaging/systemd/handoverd.local.service
GOOGLE_MESSAGES_TOOLS_DIR := $(DESTDIR)$(USER_DATA_HOME)/handover/google-messages/tools
GOOGLE_MESSAGES_SETUP ?= 1
MAN_DIR := $(DESTDIR)$(PREFIX)/share/man/man1
MAN8_DIR := $(DESTDIR)$(PREFIX)/share/man/man8
LICENSE_DIR := $(DESTDIR)$(PREFIX)/share/licenses/handover
BASH_COMPLETION_DIR := $(DESTDIR)$(USER_DATA_HOME)/bash-completion/completions
ZSH_COMPLETION_DIR := $(DESTDIR)$(USER_DATA_HOME)/zsh/site-functions
FISH_COMPLETION_DIR := $(DESTDIR)$(USER_DATA_HOME)/fish/vendor_completions.d
APPLICATIONS_DIR := $(DESTDIR)$(USER_DATA_HOME)/applications
KIO_SERVICEMENUS_DIR := $(DESTDIR)$(USER_DATA_HOME)/kio/servicemenus
NAUTILUS_SCRIPTS_DIR := $(DESTDIR)$(USER_DATA_HOME)/nautilus/scripts
NEMO_ACTIONS_DIR := $(DESTDIR)$(USER_DATA_HOME)/nemo/actions
BIN_DIR := $(DESTDIR)$(PREFIX)/bin

.PHONY: install-user uninstall-user systemd-smoke dist install-files install-google-messages-setup

install-google-messages-setup:
	install -Dm755 scripts/handover-google-messages-setup $(BIN_DIR)/handover-google-messages-setup
	install -d $(GOOGLE_MESSAGES_TOOLS_DIR)
	install -Dm644 google-messages/tools/setup_google_messages.py google-messages/tools/chromium_login_probe.py google-messages/tools/chromium_auth_capture.py google-messages/tools/chromium_browsers.py $(GOOGLE_MESSAGES_TOOLS_DIR)/

systemd-smoke: target/debug/handoverd target/debug/handoverctl
	./scripts/systemd-smoke.sh target/debug/handoverd target/debug/handoverctl

dist:
	./scripts/dist.sh

install-files:
	install -Dm755 target/release/handoverd $(BIN_DIR)/handoverd
	install -Dm755 target/release/handover-control $(BIN_DIR)/handover-control
	ln -sf handover-control $(BIN_DIR)/handover-messages
	install -Dm755 target/release/handoverctl $(BIN_DIR)/handoverctl
	install -Dm755 target/release/handover-google-messages-auth-probe $(BIN_DIR)/handover-google-messages-auth-probe
	install -Dm755 scripts/handover-guest $(BIN_DIR)/handover-guest
	install -Dm755 scripts/handover-gui $(BIN_DIR)/handover-gui
	printf '%s\n' '$(USER_DATA_HOME)' > $(BIN_DIR)/handover-gui.data-home
	install -Dm644 packaging/handover.desktop $(APPLICATIONS_DIR)/handover.desktop
	install -Dm644 packaging/handover-send.desktop $(APPLICATIONS_DIR)/handover-send.desktop
	install -Dm644 packaging/handover-messages.desktop $(APPLICATIONS_DIR)/handover-messages.desktop
	install -Dm644 packaging/file-managers/handover-send.desktop $(KIO_SERVICEMENUS_DIR)/handover-send.desktop
	install -Dm644 packaging/file-managers/handover-capture.desktop $(KIO_SERVICEMENUS_DIR)/handover-capture.desktop
	install -Dm644 packaging/file-managers/handover-markup.desktop $(KIO_SERVICEMENUS_DIR)/handover-markup.desktop
	install -Dm755 packaging/file-managers/nautilus-send-to-phone "$(NAUTILUS_SCRIPTS_DIR)/Send to Phone"
	install -Dm755 packaging/file-managers/nautilus-scan-from-phone "$(NAUTILUS_SCRIPTS_DIR)/Scan document from Phone"
	install -Dm755 packaging/file-managers/nautilus-markup-on-phone "$(NAUTILUS_SCRIPTS_DIR)/Mark up on Phone"
	install -Dm644 packaging/file-managers/handover-send.nemo_action $(NEMO_ACTIONS_DIR)/handover-send.nemo_action
	install -Dm644 packaging/file-managers/handover-scan.nemo_action $(NEMO_ACTIONS_DIR)/handover-scan.nemo_action
	install -Dm644 packaging/file-managers/handover-markup.nemo_action $(NEMO_ACTIONS_DIR)/handover-markup.nemo_action
	install -Dm644 docs/man/handoverctl.1 $(MAN_DIR)/handoverctl.1
	install -Dm644 docs/man/handoverd.8 $(MAN8_DIR)/handoverd.8
	install -Dm644 completions/handoverctl.bash $(BASH_COMPLETION_DIR)/handoverctl
	install -Dm644 completions/_handoverctl $(ZSH_COMPLETION_DIR)/_handoverctl
	install -Dm644 completions/handoverctl.fish $(FISH_COMPLETION_DIR)/handoverctl.fish
	./scripts/install-service-unit.sh "$(UNIT_SRC)" "$(USER_UNIT_DIR)/handoverd.service" "$(PREFIX)/bin/handoverd"
	install -Dm644 LICENSE $(LICENSE_DIR)/LICENSE
	install -Dm644 third_party/ukey2/LICENSE $(LICENSE_DIR)/ukey2/LICENSE
	install -Dm644 third_party/ukey2/README.md $(LICENSE_DIR)/ukey2/README.md
	@if test "$(GOOGLE_MESSAGES_SETUP)" = 1; then $(MAKE) install-google-messages-setup; fi

install-user:
	cargo build --release --locked -p handoverd -p handover-control -p handoverctl -p handover-google-messages
	$(MAKE) install-files
	systemctl --user daemon-reload
	systemctl --user reenable handoverd.service
	systemctl --user restart handoverd.service
	@XDG_RUNTIME_DIR="$${XDG_RUNTIME_DIR:-/run/user/$$(id -u)}"; export XDG_RUNTIME_DIR; \
	for attempt in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do \
		if test -S "$$XDG_RUNTIME_DIR/handover/handoverd.sock" && timeout 1 "$(BIN_DIR)/handoverctl" devices >/dev/null 2>&1; then exit 0; fi; \
		sleep 0.1; \
	done; \
	echo "handoverd did not respond over IPC; check: systemctl --user status handoverd" >&2; \
	exit 1

uninstall-user:
	-systemctl --user disable --now handoverd.service
	rm -f $(USER_UNIT_DIR)/handoverd.service
	rm -f $(BIN_DIR)/handoverd $(BIN_DIR)/handoverctl
	rm -f $(BIN_DIR)/handover-messages
	rm -f $(BIN_DIR)/handover-control
	rm -f $(BIN_DIR)/handover-google-messages-auth-probe
	rm -f $(BIN_DIR)/handover-google-messages-setup
	rm -f $(GOOGLE_MESSAGES_TOOLS_DIR)/setup_google_messages.py $(GOOGLE_MESSAGES_TOOLS_DIR)/chromium_login_probe.py $(GOOGLE_MESSAGES_TOOLS_DIR)/chromium_auth_capture.py $(GOOGLE_MESSAGES_TOOLS_DIR)/chromium_browsers.py
	rm -f $(BIN_DIR)/handover-guest
	rm -f $(BIN_DIR)/handover-gui
	rm -f $(BIN_DIR)/handover-gui.data-home
	rm -f $(APPLICATIONS_DIR)/handover.desktop
	rm -f $(APPLICATIONS_DIR)/handover-send.desktop
	rm -f $(APPLICATIONS_DIR)/handover-messages.desktop
	rm -f $(KIO_SERVICEMENUS_DIR)/handover-send.desktop
	rm -f $(KIO_SERVICEMENUS_DIR)/handover-capture.desktop
	rm -f $(KIO_SERVICEMENUS_DIR)/handover-markup.desktop
	rm -f "$(NAUTILUS_SCRIPTS_DIR)/Send to Phone"
	rm -f "$(NAUTILUS_SCRIPTS_DIR)/Scan document from Phone"
	rm -f "$(NAUTILUS_SCRIPTS_DIR)/Mark up on Phone"
	rm -f $(NEMO_ACTIONS_DIR)/handover-send.nemo_action
	rm -f $(NEMO_ACTIONS_DIR)/handover-scan.nemo_action
	rm -f $(NEMO_ACTIONS_DIR)/handover-markup.nemo_action
	rm -f $(MAN_DIR)/handoverctl.1
	rm -f $(MAN8_DIR)/handoverd.8
	rm -f $(LICENSE_DIR)/LICENSE $(LICENSE_DIR)/ukey2/LICENSE $(LICENSE_DIR)/ukey2/README.md
	-rmdir $(LICENSE_DIR)/ukey2
	-rmdir $(LICENSE_DIR)
	rm -f $(BASH_COMPLETION_DIR)/handoverctl
	rm -f $(ZSH_COMPLETION_DIR)/_handoverctl
	rm -f $(FISH_COMPLETION_DIR)/handoverctl.fish
	-rmdir $(GOOGLE_MESSAGES_TOOLS_DIR)
	-rmdir $(DESTDIR)$(USER_DATA_HOME)/handover/google-messages
	-systemctl --user daemon-reload
