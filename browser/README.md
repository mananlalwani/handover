# Continue with Handover

With a paired phone online, select the extension and choose the phone. The popup shows the origin before you send. Android offers the page on the home screen and, when notifications are allowed, in a notification.

## Local setup on Linux

Build and install the matching daemon and CLI first. From the repository root, register the native messaging host for your browser.

```sh
python3 browser/install-host.py firefox
python3 browser/install-host.py chromium
python3 browser/install-host.py google-chrome
```

Run only the command for your browser. The default executable is `~/.local/bin/handoverctl`. Use `--cli /absolute/path/to/handoverctl` to override it. Registrations share a launcher, so the last CLI selection applies to all registered browsers.

- In Firefox, open `about:debugging#/runtime/this-firefox`, choose **Load Temporary Add-on** and select [extension/manifest.json](extension/manifest.json). Reload it after restarting Firefox.
- In Chromium or Chrome, open `chrome://extensions`, enable developer mode and choose **Load unpacked** on the `browser/extension` directory.

These instructions assume a regular Linux browser installation. Sandboxed browsers may need additional native messaging support. To remove the integration, remove the extension and the registration file printed by the installer. After removing all registrations, delete `~/.local/lib/handover/browser-host`.

## Privacy and compatibility

The popup reads the active tab only when invoked. Private tabs are excluded. Only selecting a phone submits the URL and title. The URL includes the query string and fragment, which can contain private information. The extension does not read cookies, browsing history or page contents. No account or browser sync is required.

A queued request can still fail. The receiving side decides whether to offer a continuation or an ordinary link according to peer support. A continuation expires after 15 minutes. Android's **Send to PC** shares links in the opposite direction without an extension.

Run `node --test browser/popup.test.js` for the popup checks.
