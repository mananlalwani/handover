# Handover Google Messages client

Handover's independent Google Messages client supports SMS and RCS through Google Messages on your phone and Google's companion service. It runs in-process inside `handoverd`.

[`crates/handover-google-messages`](../crates/handover-google-messages) handles authentication, registration, UKEY2 pairing, encrypted updates, paged history, text and media, replies, reactions, delivery evidence, and phone unpairing. Google protocol types and credentials stay below the normalized contract; `handoverd` owns the normalized accounts, conversations, messages, and outgoing-operation state exposed to clients.

- Sending requires an authenticated phone capability response; acceptance does not prove delivery.
- Interrupted sends record an `unknown` outcome and are never retried automatically.
- Disconnect requires a confirmed phone unpair before removing a confirmed account's credentials.

## Setup

Install the optional browser setup tool with `make install-user GOOGLE_MESSAGES_SETUP=1` or `./install.sh --with-google-messages-setup` (requires Python 3 and an installed Chromium browser). See the [browser setup guide](../docs/user-guide.md#browser-setup).

Confirmed pairing records use restricted local files (`0600`), and Google authentication stays in desktop Secret Service. The temporary browser profile is deleted before pairing begins.

First-party source builds and observed field meanings are recorded in [protocol evidence](protocol-evidence.md).

## Integration and licensing

The in-process service implements the [Google Messages service contract](../docs/gmessages-helper.md). See [Known limitations](../docs/user-guide.md#known-limitations) for unavailable operations.

Handover's client code is licensed under [MIT](../LICENSE). The included [UKEY2 dependency](../third_party/ukey2/README.md) retains Apache-2.0 licensing.
