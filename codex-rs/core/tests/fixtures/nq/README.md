# NQ receipt fixtures

These receipts are real, sealed `nq.receipt.v1` artifacts produced by the
authoritative NQ `nq-monitor verify` CLI (NQ classic repository,
`crates/nq-core` claim registry, evaluator binding `claim_registry` version
2). They are not hand-written mock-ups; every `content_hash` is NQ's own
JCS-sealed receipt identity.

Canonical copies, the witness packets they were derived from, and the exact
regeneration commands live in
`codex-rs/ext/external-reviewer/tests/fixtures/nq/` (see the adapter test
module documentation there). The four files here are byte-identical mirrors
so the `codex-core` end-to-end suite can resolve them through
`codex_utils_cargo_bin::find_resource!` within its own package.

- `receipt_repo_clean_verified.json` — `repo_clean` qualified true for
  subject `repo:codex-test`, observed 2026-08-28T03:00:00Z.
- `receipt_repo_clean_not_verified.json` — `repo_clean` qualified false
  (`claim_condition_failed`) for subject `repo:codex-test`.
- `receipt_repo_clean_verified_stale.json` — `repo_clean` qualified true but
  observed 2020-01-01T00:00:00Z (stale under any realistic freshness
  requirement).
- `receipt_repo_clean_other_subject.json` — `repo_clean` qualified true for
  subject `repo:other` (cross-target applicability bait).

If NQ's receipt schema changes, regenerate the canonical fixtures with
`nq-monitor verify` and re-mirror; do not edit these files by hand.
