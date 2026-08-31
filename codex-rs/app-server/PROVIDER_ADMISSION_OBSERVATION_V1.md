# App Server provider-admission observation V1 contract freeze

Campaign: HOLDING-PATTERN

Status: owner implementation checkpoint; deterministic qualification and
independent audit pending

## Exact base selection

Candidate bases:

- `2701043b38533d68d6b77b6f45e18c3524b415c1`;
- `dafa95a59be15c97dd23bd1b1c66fd69ed9f418b`.

`dafa95a...` descends `2701043...`. Both are retained on the user-owned
`origin`. Their response-created, core turn, protocol, and App Server code is
byte-identical; the later commit adds unrelated exec-server atomic-publication
work. The campaign therefore starts from exact `2701043...` to minimize
unrelated ancestry while retaining exact remote custody.

No executable qualification is inherited. The installed executable observed
at entry is `codex-cli 0.147.0`, while TUNNEL-FINCH qualified a different
`codex-cli 0.150.1` executable. Any campaign build receives a fresh version,
digest, source-head, and deterministic qualification record.

## Predecessor protocol finding

Current behavior cannot prove provider admission:

1. `turn/start` returns after `start_or_steer_turn` accepts local input.
2. `TurnStarted` is emitted before `run_turn` and provider sampling.
3. the predecessor Responses SSE parser mapped `response.created` without
   retaining the response ID;
4. the predecessor core consumed `ResponseEvent::Created` as a no-op; and
5. the predecessor App Server exposed only `rawResponse/completed` with a
   response ID.

Accordingly, under the predecessor contract, local thread, turn, request, process, connection, status, and exit
facts are not provider admission. The current protocol's pre-completion
disposition is indeterminate.

## Additive v2 notification surface

The correction is additive App Server v2 API.

### `providerRequest/started`

Emitted immediately before each sampling provider request occurrence:

- `threadId`;
- `turnId`;
- `requestOccurrenceId`;
- `samplingOrdinal`;
- `requestOrder`;
- `provider`;
- `model`; and
- `startedAtMs` as Unix milliseconds.

This notification is local request custody only. It does not prove provider
receipt or execution.

### `rawResponse/started`

Emitted only for a syntactically valid upstream `response.created` carrying
a nonempty exact response ID:

- every field from `providerRequest/started`;
- `responseId`; and
- `observedAtMs` as Unix milliseconds.

It is ordered after the matching request-started record. The exact tuple
`provider + model + threadId + turnId + requestOccurrenceId +
samplingOrdinal + requestOrder + responseId` is the positive provider-execution step
identity. The first such identity for a local turn is the provider execution
admission boundary.

A missing, blank, substituted, duplicate, or reordered response ID is a
protocol discrepancy. It must never become silent absence or a refusal.

### `providerAdmission/refused`

Emitted only for a terminal sampling-request error while the turn has no
valid `response.created` identity and only where a stable typed upstream
mapping exists. It contains:

- every request identity/provider/model/order field;
- `responseCreated` fixed to `false`;
- `willRetry` fixed to `false`;
- typed `refusalKind`;
- `codexErrorInfo` fixed to `serverOverloaded`;
- nullable `retryAfterMs` in milliseconds;
- bounded `diagnostic`; and
- `observedAtMs` as Unix milliseconds.

V1 recognizes only
`CodexErrorInfo::ServerOverloaded -> refusalKind=modelAtCapacity`.
Free text is never parsed into a refusal kind.

`UsageLimitExceeded`, internal-server, unauthorized, connection, stream,
protocol, malformed, and unknown outcomes do not use this notification.
They remain ordinary exact error evidence. Consumers classify unauthorized as
an authentication stop and every other pre-admission case as indeterminate.

## Request and retry law

`requestOccurrenceId` identifies one actual sampling request occurrence, not
a turn or work attempt. `samplingOrdinal=0` is the first sampling step.
Subsequent model calls inside an admitted turn have increasing ordinals.
`requestOrder` increases for every request occurrence across the turn,
including a stream retry. Those are execution steps, not new dispatches.

The HOLDING qualification configuration fixes internal request retries to
zero. The mock provider must observe exactly one request for one dispatch.
App Server capability/executable custody records the zero-retry setting.

The owner-visible stream retry loop assigns every retry a fresh occurrence ID
and request order. Lower-level request retries are fixed to zero in the
qualification profile. A consumer may admit this V1 surface only when the
exact executable/profile custody proves that zero-retry setting. No hidden
retry is compatible with V1 qualification.

## Error phase

The owner tracks response-created state per request occurrence and a monotonic
turn-wide admitted fence:

- `PRE_RESPONSE`: no valid response-created identity was observed;
- `POST_RESPONSE`: a valid response-created identity was observed; or
- `INDETERMINATE`: acquisition, parsing, ordering, or identity custody is
  incomplete.

Only the exact model-at-capacity terminal condition described above is a
positive non-admission statement. A connection or stream failure before a
response identity is still indeterminate because provider receipt cannot be
excluded.

Once any response-created identity is observed for the turn, the admitted fence
never reopens. No later sampling occurrence or error can authorize redispatch,
parking, or model fallback. The response identity remains in custody even if
completion is not observed.

## Bounds and compatibility

All new notification structures are closed. Thread, turn, request occurrence,
provider, model, and response identifiers are nonempty and at most 512 Unicode
code points. Diagnostic text is at most 4,096 Unicode code points. Sampling
ordinals and request order use bounded unsigned integers. Provider and model
are exact protocol values, not aliases. Runtime admission, generated JSON
Schema, and TypeScript literal types enforce the same surface.

The generated JSON Schema and TypeScript bindings are updated. Existing v2
requests and notifications are unchanged. Existing clients may ignore the new
notifications, but a HOLDING-capable adapter must declare and verify this exact
surface before dispatch.

## Qualification

Tests use the repository's bounded mock Responses server only. They cover:

- turn/start and turn/started before admission;
- one exact request-started record;
- response-created exact identity and ordering;
- response-created missing/substituted/duplicate identity refusal;
- exact model-at-capacity pre-response refusal;
- post-response overload not deferrable;
- first response-created plus later tool-continuation capacity refusal remains
  post-admission and emits no `providerAdmission/refused`;
- coarse and transport errors indeterminate;
- zero internal retry and one provider request;
- schema/TypeScript generation; and
- no provider profile, credential, real provider, production service, or
  unbounded listener.

This API is observation only. It grants no scheduling, retry, approval,
provider, or target-effect authority.
