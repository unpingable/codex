# IRON-CHORUS exact-authorization continuation

This crate participates in the implementation pair Codex 6e21836d37 and AG
625f1d8. AG doctrine and the sealed host packet are committed at AG a1d851b.
The common campaign branch is
campaign/iron-chorus-ag-codex-exact-occurrence-authorization-continuation-v1.

## Boundary

Admissibility produces an exact continuation containing the canonical action,
review occurrence, and exact admissibility receipt. Native/user approval runs
next. Only an approved action reaches the fresh AG authorization contributor.
An AG result is preserved as its own typed decision and is never represented
as native approval.

The receipt identity uses the external-reviewer-owned canonical transcript:
`evaluation_time` in Unix seconds, `evidence_used` in supplied order,
`profile_id`, and `profile_revision`; every evidence object binds the exact
requirement, fact, receipt, qualifier, and qualifier-revision fields, with
absent optional provenance encoded as JSON `null`. Reviewer intake recomputes
the digest before exposing a Continue result. Request construction recomputes
it again before generating a request or occurrence identity and before client
custody or send. AG independently reconstructs and validates the same
transcript before any daemon custody, governed state, or spend.

Exec through ToolOrchestrator, prepared apply-patch, and prepared MCP are the
only handler mechanics classified as supported for the installed contributor.
They construct family-specific canonical actions and reach exact authorization
after native approval and before effect. Dynamic, spawn/subagent, control,
extension, resource, and other direct handler families have no such mechanics
gate in this version; with a contributor installed they fail closed before
their handler. The initial mechanics history and every alternate
transition history each request a distinct durable authorization occurrence.
Native denial, timeout, or abort occurs before that request, so it spends no AG
authority.

An Authorized response carries the exact AG campaign, occurrence,
authorization, spend, issuance, standing-resolution, and mandate references.
It does not dispatch. The core currently returns
DocketCustodyUnavailable because no installed adapter accepts AG's
authenticated signed issuance into Docket's canonical custody. No shadow
Docket protocol exists in Codex, and no production contributor is installed
by these commits.

Prepared MCP calls with hosted-file parameters stop earlier with
HostedFilePreparationUnmodeled: exact file bytes/digests and the separate
upload effect are not modeled. Neither upload nor MCP transport begins.

## Client custody and reconciliation

The client requires an euid-owned mode-0700 custody directory. It creates and
syncs one mode-0600 *.pending.json request before socket send while holding a
cross-process claim fence. Any pending result blocks every fresh occurrence.
Cancellation, timeout, transport/infrastructure failure, malformed response,
or response-identity mismatch remains OutcomeUnknown.

Reconciliation presents the exact prior request to AG's read-only lookup,
including the complete request digest. OutcomeUnknown retains the pending
record. A validated Resolved result or exact NotFound result is published to
terminal custody without creating an occurrence or effect. A terminal
occurrence cannot be replayed.

The lifecycle vocabulary keeps native denial/timeout/abort, AG refusal,
indeterminate result, infrastructure failure, outcome unknown, prior unknown,
resolved replay, hosted-file modeling stop, Docket refusal/unknown/unavailable,
execution failure, ExpectedStateMismatch, settlement, reconciliation, and
observation distinct where those contracts are available.

## Qualification

Status: **pending independent re-audit**. The previous acceptance was refused
because receipt identity was not recomputed at both cross-process boundaries
and unsupported direct handlers could continue without the exact contributor.
The repaired isolated head includes deterministic substitutions for every
bound receipt field, the shared cross-boundary vector, invocation-level
zero-effect cases for distinct authorization outcomes, explicit unsupported
family gating, native-denial-before-AG coverage, and the hosted-file no-upload
stop. It is not pushed or activated pending fresh independent acceptance.

Repaired-head host-supported results are 140 passed for the combined
`codex-ag-authorization` and `codex-external-reviewer` run (one real-daemon
case skipped by default), 16 passed for `codex-extension-api`, 47 passed for
the focused core reviewer/registry/continuation/MCP run, and one passed for
the ignored real interop case against the daemon built from the paired AG
repair checkout.

Historical pre-repair qualification ran:

- codex-ag-authorization: 42 normal tests passed and one real-daemon case is
  ignored by default;
- the real-daemon case against the built AG binary: one passed;
- codex-external-reviewer: 92 tests passed as part of the combined
  authorization/reviewer run;
- codex-extension-api: 16 passed;
- focused core admissibility: 20 passed;
- focused continuation lifecycle/Docket stop: two passed;
- focused prepared MCP: seven passed;
- focused prepared apply-patch: eight passed.

The adjacent AG/Docket qualification separately proved canonical signed
issuance, Docket custody, exactly-once local fixture execution, settlement, and
transport-corpus conformance at Docket
c49ad8d0f26fb2a13b9dbafdde84d7abfe1f867b. That downstream evidence does not
remove the Codex-to-signed-issuance adapter stop described above.
