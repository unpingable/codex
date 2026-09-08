# Codex classic retirement: active contract dependency

> Historical prerequisite inventory, preserved rather than rewritten. The
> missing contract and registered candidate have since been implemented; see
> [IMPLEMENTATION_RETURN.md](IMPLEMENTATION_RETURN.md) for current source,
> tests, review corrections, scope and remaining independent/integration gates.

2026-09-08. Owner: Codex retirement lane; integration owner: Constellation main
loop. Status: **BLOCKED ON PRECISE NQ-ng SEMANTIC CONTRACT**, not indefinite
deferral, implementation acceptance, deployment evidence, or an M2 reopening.

## Observed boundary

Inspected owner `/data/git/codex`, branch
`campaign/linux-otmpfile-custody-spike`, HEAD
`2701043b38533d68d6b77b6f45e18c3524b415c1`. Tracked diff is empty;
59 untracked files remain untouched. In particular, the entire
`codex-rs/ext/external-reviewer` crate and both NQ fixture directories are
untracked. Exact adapter SHA-256:
`874966561ad089da949672ce8c3378d7df13eda21bb048b755066c55ea380389`.
HEAD alone does not identify that candidate. This lane's isolated worktree does
not import it. No currently running/deployed reviewer was established.

Corrected census owner: model-execution
`12ddff81ac0866a18a4e79278fa33da2b32c06e4`,
`contract/classic-census-scope-amendment-20260908.md`. Its source snapshot and
excluded dimensions remain evidence, not a compiler graph or universal absence
claim. The following are current consuming paths, not historical references:

| Consumer | Role and current exercise boundary | Required migration |
| --- | --- | --- |
| `codex-rs/ext/external-reviewer/src/nq_adapter.rs:254` | Candidate library translates classic `nq.receipt.v1`, Track B claim-registry receipts into subject-scoped facts. `verified` gives true; condition-failed gives false; other dispositions give no established item. | NQ-ng-owned repository qualification semantics and modern receipt/projection adapter. Docket launch custody cannot establish repository cleanliness. |
| `codex-rs/ext/external-reviewer/src/nq_adapter_tests.rs:25` | Candidate unit tests load sealed classic receipts. Positive, negative, stale, conflicting, wrong-subject and malformed cases are present in source; not rerun here. | Modern owner-generated fixtures and equivalent behavioral tests, preserving old receipts only as historical/explicit rejection specimens. |
| `codex-rs/ext/external-reviewer/tests/fixtures/nq/README.md:9` | Active regeneration instructions require classic `nq-monitor verify --claim repo_clean`; five receipts/four witness packets. | Disable classic regeneration in adopted candidate and replace with exact modern producer/replay commands. Do not relabel old seals as NG. |
| `codex-rs/core/tests/suite/external_reviewer_admissibility.rs:1477` and `core/tests/fixtures/nq/` | Candidate end-to-end tests mirror receipts and exercise Continue/Refuse/Indeterminate and prepared-patch decisions. | Migrate both fixture copies together, then exercise actual dispatch and prepared boundaries. |

Neither the workspace `Cargo.toml` nor core's `Cargo.toml` registers
`codex-external-reviewer`; `core/tests/suite/mod.rs` does not register either
external-reviewer suite. An untracked BUILD.bazel exists, but is not evidence of
a built or deployed target. Thus these paths are executable/test *candidate*
obligations; there is no observed current default build execution of them.
The reference daemon consumes generic evidence in requests, not a hidden
classic subprocess; the classic executable dependency is fixture generation.

Committed `tools/dispatch_review.rs` was introduced at
`3e2e9a71376864550f15fc8e81cd3bfdaabd6de3`; current
`core/src/tools/registry.rs:665` invokes it after hook argument rewriting and
before dispatch. `core/src/tools/approvals.rs:434` runs PermissionRequest only
inside request_approval: it cannot be the universal integration boundary.
Prepared review and its current test remain separate from execution custody;
this migration must not strengthen their guarantees by implication.

## Missing capability and dependency order

Inspected NQ-ng exact `9f1b081b7fc5b2d99fb92ee6b0ac4107c7e7dfe4` at
`/data/git/.worktrees/nq-ng-operator-beta-profile-v1`. Its compiled
`crates/nq-profiles/src/registry.rs:7` contains conformance, host, systemd-unit,
and HTTP-endpoint profiles, not repo_clean/claim_registry. `ProfileModule` in
`crates/nq-profiles/src/lib.rs` owns validation and projection. Its durable
diagnostic contracts do not themselves give arbitrary Git witness packets
repo-clean semantics. No binary-name substitution is admissible.

1. **NQ-ng profile owner:** qualify one bounded repository-state profile and
   witness producer: exact repository/worktree identity, observation subject,
   status vocabulary, admitted evidence identity, timestamp/freshness and
   unavailable/contradictory evidence. Define precisely whether clean includes
   untracked files, ignored files, submodules and concurrent mutation; preserve
   exclusions. A present observation must not imply future execution binding.
2. **NQ-ng contract owner:** expose independently checkable exact-profile
   evidence/projection with true, established-false and not-established kept
   distinct. Define wrong-subject, expired, malformed and failed-check outcomes.
   Do not equate a transport/checker failure with a negative proposition.
3. **Codex candidate owner, coordinated by main integration:** admit a bounded
   snapshot of the currently untracked reviewer separately from unrelated
   publication/MCP work; establish Cargo/Bazel and test registration. Then
   replace the classic adapter with a modern, pinned evidence adapter, preserving
   provenance and source ownership. No silent fallback or dual automatic route.
4. **Integration owner:** regenerate modern fixtures, replay them, and qualify
   integrated dispatch/prepared-review behavior on exact Codex/NQ-ng revisions.

NQ-ng owns diagnostic/qualification claims; Codex owns reviewer-policy decisions
and local dispatch; AG-ng owns any later action authorization; Docket owns any
later governed execution custody. Neither AG-ng nor Docket is required merely to
rename this evidence adapter. If action authorization is added, it is a distinct
contract, not a receipt-to-boolean side effect.

This dependency blocks **classic-retirement completion and modern Codex
admissibility integration**, not accepted M2 or its first showing. Work on the
candidate's non-NQ review/dispatch contract can proceed independently; adopting
unrelated dirty files is not authorized by this note.

## Retirement acceptance for this lane

- Modern owner-generated positive clean and established-dirty evidence drives
  Continue and Refuse respectively, under the actual selected profile policy.
- Missing, expired, cross-subject, contradictory and interrupted/unavailable
  qualification yields Indeterminate or explicit reviewer failure as specified;
  malformed/unsupported evidence never becomes permission.
- Both generic dispatch and prepared-patch witnesses preserve the same call
  identity and show no unauthorized continuation after Refuse/Indeterminate.
- Exact evidence identity and qualifier revision survive adaptation. Validate
  actual seal/checker semantics, not just a `sha256:` string's shape (the old
  adapter's identity check is not a cryptographic recheck).
- Tests actually registered and run on integrated revisions; fixture generator
  executes only the pinned modern owner. Classic cannot be discovered through
  PATH or silently used when the modern checker is unavailable.
- Scanner and build/test path inventory rerun with explicit exclusions.
  Historical receipts/notes may remain clearly labeled and non-regenerating;
  executable classic consumers or active regeneration instructions may not.

Observed validation this pass: read-only source/registry/build-registration
inspection and exact source hashing. Replacement positive/refusal/uncertainty
execution is **NOT_RUN** because the above NQ-ng contract is absent; no replacement
behavior or completion certificate is claimed. This note is a concrete dependency
handoff, not implementation of a speculative generic profile framework.
