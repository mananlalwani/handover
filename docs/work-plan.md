# Remaining work

## Google Messages

- Resolve the incoming RCS registration failure using a successful first-party
  registration for comparison. See [typing](gmessages-typing.md).
- Establish first-party request, completion, and reconciliation evidence before
  adding conversation creation, message deletion, or outgoing typing. See the
  [protocol evidence](../google-messages/protocol-evidence.md).

## Compatibility and distribution

- Keep [IPC protocol 1](ipc.md) experimental until the compatibility policy can
  be supported for external clients.
- Publish Arch packages to the AUR after maintaining reproducible install and
  upgrade checks. Additional distribution formats are optional follow-up work.

Implemented behavior and current limits belong in the [user guide](user-guide.md)
and [known limitations](KNOWN_LIMITATIONS.md). Test commands belong in
[Contributing](../CONTRIBUTING.md).
