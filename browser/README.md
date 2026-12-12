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

## Resume a video or article

Open the popup at the position you want to share. If it offers **Start at**, leave the box checked to include that position or uncheck it to send the original link. The position comes from when the popup opens.

- YouTube watch pages use a timestamp when the player exposes a finite video position. Direct MP4, WebM and Ogg video links use a time fragment such as `#t=83`.
- On a scrolled article, Handover looks for a heading with an ID in the article or main content. The receiver jumps to that heading, so the section can be read on a different screen size. Existing article fragments take precedence.
- If capture fails or the page is unsupported, Handover offers the original link. The receiving browser or app must understand the link and have access to the content. Some players start at the beginning.

From Android, use a site's timestamped share link or a section link when available. Android sends the supplied link without inspecting other apps. Reload the extension after upgrading so the browser picks up the scripting permission.

## Privacy and compatibility

The popup reads the active tab only when invoked. Private tabs are excluded. Selecting a phone rechecks the active tab before submitting the reviewed URL and title. If the tab or address changed, reopen the popup to review the new page. The URL includes the query string and fragment, which can contain private information. The scripting permission lets the extension inspect playback timing, media identity and heading positions and IDs in that tab. It does not collect article text, cookies or browsing history. No account or browser sync is required.

A queued request can still fail. The receiving side decides whether to offer a continuation or an ordinary link according to peer support. A continuation expires after 15 minutes. Android's **Send to PC** shares links in the opposite direction without an extension.

Run `node --test browser/popup.test.js` for the popup checks.
