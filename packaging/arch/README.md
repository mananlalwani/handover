# Arch packages

These PKGBUILDs install Handover under `/usr` and register the `handoverd` systemd user service. Build either package from its directory with `makepkg -si`.

## Switch from a user installation

If you previously ran `make install-user`, remove it first:

```sh
make uninstall-user
```

Or remove the user binaries and service manually:

```sh
systemctl --user disable --now handoverd.service
rm -f ~/.local/bin/handoverd ~/.local/bin/handoverctl \
      ~/.local/bin/handover-control ~/.local/bin/handover-messages \
      ~/.local/bin/handover-gui ~/.local/bin/handover-google-messages-setup
rm -f ~/.local/share/systemd/user/handoverd.service
systemctl --user daemon-reload
```

## Install

From a clone of this repo:

```sh
cd packaging/arch/handover-git
makepkg -si
systemctl --user daemon-reload
systemctl --user enable --now handoverd.service
```

- [`handover`](handover) builds the `v0.5.0` release tarball.
- [`handover-git`](handover-git) builds the latest commit from GitHub.

They provide and conflict with the same package; remove one before installing the other. Both include built-in Google Messages support and the optional browser setup tool.

Follow the [pairing instructions](../../README.md#android-and-pairing) to connect your phone.
