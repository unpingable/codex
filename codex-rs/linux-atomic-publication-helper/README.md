# Linux atomic publication helper

This crate builds one executable exposing only `PublishCompleteFileIfAbsent` over one-shot
stdin/stdout frames. After the absolute normalized target is resolved without following symlinks,
its meaning is the retained parent directory object plus the basename. Renaming or replacing the
original parent pathname does not retarget publication.

The request is `operation_id`, native target-path bytes, and complete content. The helper can reply
`Applied`, `ExpectedStateMismatch`, `Unsupported`, or `NoMutationFailure`; it never replies
`OutcomeUnknown`. The caller derives `OutcomeUnknown` when request delivery may have completed but
the process or reply disappears, and it does not retry. A startup handshake lets loss before request
delivery remain a known no-mutation failure. The executable never starts a shell or another child.

The installed executable must begin with only `CAP_DAC_READ_SEARCH` and `CAP_SETPCAP` effective and
permitted (no inheritable or ambient capabilities). It immediately becomes non-dumpable, removes
every bounding capability except `CAP_DAC_READ_SEARCH`, removes `CAP_SETPCAP`, enables
`NoNewPrivs`, and verifies the final state before accepting a request. Qualification uses a copy of
the debug executable with `cap_dac_read_search,cap_setpcap=ep` applied by an administrator or an
equivalent isolated privileged setup; the Codex caller itself retains no capability.

Debug builds optionally accept a test-control fd for deterministic phase synchronization. Release
builds do not inspect that environment variable. Content is bounded to 8 MiB, target bytes to 4096,
operation IDs to 128 bytes, and exactly one request is accepted. There is no named-temp fallback,
daemon, remote protocol, durable operation ledger, or automatic retry after `OutcomeUnknown`.

The complete-state claim covers regular-file bytes, destination identity, invoking-user ownership,
and the `0666` creation mode filtered by the helper's inherited umask. It does not cover xattrs,
ACLs, SELinux labels, timestamps, or other extended metadata. No `fsync` is performed, so neither
file data nor the directory entry is claimed durable across crash or power loss.
