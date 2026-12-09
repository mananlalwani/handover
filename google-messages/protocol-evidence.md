# Google Messages protocol evidence

The native client is independently authored from Google's public web client and
first-party observations. No downloaded client code or generated definitions are
included in this repository. This record preserves the source builds, field
meanings, and observed limits behind the implementation.

## Mark-read and replies

The public bootstrap capture from November 7, 2026 identifies build
`messagesweb.mw.en_US.CU37_ktczas.O`. Its `conversation-public.js` was 2,767,426
bytes, with SHA-256
`e75370a39d88704396ab7cf776d12f9220ff1938291cfac78424f628651cc071`.

The web client's `Dn` sends phone action 10 with the conversation identifier in
field 2 and an optional message identifier in field 3. Handover omits optional
field 4. The `mGa`/`nGa` declaration confirms the string fields. `Dn` awaits a
response without interpreting a success field. The `kI` conversation projection
reads unread count from field 6, using protobuf's zero default.

A correlated live action-10 completion had zero encrypted, plaintext, and
auxiliary payload bytes. The receiver accepts that empty completion only for
actions that explicitly support it. It supplies no read-state evidence; a
subsequent authenticated inventory determines whether the conversation remains
unread.

The `r8a` reply projection reads reply field 3, body field 2, then text field 1.
Handover preserves this excerpt as `reply_preview`, without creating an original
message from it. The `Tr` identity projection distinguishes field 1, the phone
ID `Ic`, from field 2, the transport ID. Handover's normalized message identity
uses the phone ID, so reply targets prefer field 6.1 over field 6.2.

The `lda` lookup requests phone action 36 with message field 1 and optional part
field 2. Its response projects a full message from field 1. Handover reuses that
lookup without a part for original-message retrieval. Synthetic transport tests
cover successful direct retrieval.

Older cached replies can retain transport IDs. An explicit context refresh uses
the source reply's stored provider page boundary and requires its exact identity
in the response. It then follows the corrected target. Text, adjacency, and
timestamps never establish message identity.

Reaction actors are normalized from authenticated conversation participant roles.
The private alias index is bounded and scoped to account and conversation.
Unknown ownership cannot authorize removal of a reaction.

## Multiple attachments

A public bootstrap capture on November 14, 2026 used build
`messagesweb.mw.en_US.uwar1xJBL1A.O`. Its bundle SHA-256 was
`8ad7b249e55fb95324b08afec35881c15180be1a409333e12ec627f9440b368b`.
No account, cookies, or messages were accessed.

The `oA.XP` selector enumerates and orders a logical message's parts. The `G$a`
builder maps them to repeated content field 10 through `Kv`. Each media part
retains its filename, MIME type, upload identity, size, and key; text is a
separate part. The Bugle backend wraps the result once in `Vv` and submits phone
action 3.

A local synthetic harness evaluated the extracted builder with two image entries
and one caption, using inert field setters. It retained three parts in one
content object without making network requests. This establishes collection
behavior, not phone acceptance or delivery.

Handover uploads files sequentially and constructs one send request after every
upload succeeds. Ten attachments is Handover's limit, not an observed provider
maximum.

## Conversation creation, deletion, typing, and single-conversation refresh

From the same unauthenticated public `mw_conversation` module
(`messagesweb.mw.en_US.UzOSF1rnKaM.O`):

- **Action 9 (`CreateConversation`):** request `_.sIa` sends repeated
  `Destination` (`field 2`, with `field 1: kind = 1` for phone addresses and
  `field 2: address`) and `field 4: rcs_group`; response `_.xIa` returns the
  created/existing conversation in `field 2` and result code `field 3` (`1` =
  success).
- **Action 12 (`Typing`):** request `_.cLa` wraps `UIa` in `field 2` with
  `field 1: conversation_id`, `field 3: active`, and `field 4.1: conversation_id`.
  Completes with an empty body.
- **Action 23 (`DeleteMessage`):** request `_.yGa` sends `field 2: message_id`;
  response `_.BGa` returns `field 2: bool success`. Gated on Action 31 send
  capabilities (`yY`).
- **Action 43 (`GetConversation`):** request `EHa` sends `field 1:
  conversation_id` and `field 2.1: conversation_id`; response `FHa` returns the
  single conversation in `field 1`. Used after Action 10 (`mark_read`) to
  refresh the target conversation's unread count without re-fetching full
  inventory.

## Incoming typing

Google's public `mw_rcs_chat` and `mw_conversation` modules from build
`messagesweb.mw.en.HdTbpeC64eA.O` use [RFC 3994](https://www.rfc-editor.org/rfc/rfc3994)
`isComposing` XML with active/idle states and a 60-second refresh. The observed
RCS module SHA-256 was
`19d3834da42622b98faf6fa6ea959f66f334363524aec2136073daa96858e88c`.
Registration uses `Registration/SignInSecondary` and a separate receive stream.
No third-party implementation or generated definitions were used.

Google's public module from build `comms-messages.web-server_20261110.01_p0`,
module version `messagesweb.mw.en_US.nzGU8ZMoY3I.O`, had SHA-256
`537120b73848685202260f13d960b8c3491656538daa640b3da020abbbd7f28c`.
Its declared registration layout matches the native request's account, phone,
web-device information, SPKI key, and receive features.

Keep request bodies, keys, addresses, tokens, and authenticated captures out of
logs and committed records.

See the [helper contract](../docs/gmessages-helper.md#incoming-typing) for receiver
validation and unsupported events.

## Structured conversation identifiers

A public `mw_conversation` module capture on December 9, 2026 from build
`messagesweb.mw.en_US.UzOSF1rnKaM.O` (accessed unauthenticated; no account,
cookies, or messages accessed) shows Google Messages reading conversation IDs
from a nested submessage (`field 1: string`) when the legacy flat string field
is empty:

- Conversations (`_.lu`): flat `field 1` falls back to `field 31.1`.
- Messages (`_.Gu`): flat conversation ID `field 7` falls back to `field 23.1`,
  and flat message ID `field 1` falls back to `field 24.1`.
- Send replies (`_.Ru`): flat message ID `field 2` falls back to `field 4.1`.

Handover accepts both the legacy flat fields and the nested `31.1` / `23.1` /
`24.1` / `4.1` fields when projecting conversations, history pages, live
message updates, and send acknowledgements.

## Additional phone actions

The same public `mw_conversation` capture (`messagesweb.mw.en_US.UzOSF1rnKaM.O`)
documents these encrypted Gaia session actions:

- Action `9` (`CreateConversation`): request `{ tag 2: repeated Destination { tag 1: 1, tag 2: address }, tag 4: rcs_group }`; response `{ tag 2: conversation_bytes, tag 3: result_code (1 = success) }`.
- Action `12` (`Typing`): request `{ tag 2: { tag 1: conversation_id, tag 3: active, tag 4: { tag 1: conversation_id } } }`; empty completion allowed.
- Action `15` (`UpdateConversation`): request `{ tag 2: action_code, tag 3: conversation_id, tag 6: { tag 1: conversation_id } }`; response `{ tag 1: bool success }`. Only directly confirmed sub-action codes are accepted (`1` = delete conversation, `3` = unarchive, `4` = archive); any other code is rejected fail-closed.
- Action `23` (`DeleteMessage`): request `{ tag 2: message_id }`; response `{ tag 2: bool success }`.
- Action `43` (`GetConversation`): request `{ tag 1: conversation_id, tag 2: { tag 1: conversation_id } }`; response `{ tag 1: conversation_bytes }`. Used after Action `10` (`MarkRead`) to refresh a single conversation without re-listing the full inbox.
