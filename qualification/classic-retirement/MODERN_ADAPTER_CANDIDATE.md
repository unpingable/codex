# Modern reviewer migration candidate

The external reviewer now requires explicitly pinned NQ-ng repository-state
replay, maps clean/changes/not-established to true/false/no evidence, and retains
exact subject, receipt and qualifier source identity. Consumer profile policy
still owns subject selection and age; replay of a historical observation is not
future worktree custody. The sample core policies reference the enrolled fixture
repository, not an inferred live tool-workspace identity.

`generate_modern_fixtures.py` builds ordinary Git inputs, runs only the pinned
NQ-ng producer/replayer and updates both fixture copies. Historical witness
packets are comparison/rejection specimens only; original classic receipt
hashes and source bytes remain preserved. No classic executable is required.

Candidate scope: generic dispatch and prepared apply-patch review are registered
in Cargo and the core test entrypoint. The admitted candidate also contained an
unrelated prepared-MCP contributor whose API/runtime is absent from this base.
Its exact implementation and test intent remain preserved in the primary
checkout, admission commit and three `PREPARED_MCP_*_UNADMITTED.rs.txt` files.
No broken feature is advertised as supported. Its wire-format/evaluator tests
remain registered where they do not require that missing runtime. This exclusion
does not remove any classic-dependent test or migration obligation.

Observed: reviewer72/72 tests passed, no skips, against frozen NQ f929d4c binary
sha256:ae0a0acd1a2d6f8fc3482bb430b76231881e1b1300f1cf0496ba308a9909e805.
Core run001 exposed additional unadmitted prepared-MCP test dependencies; that
run is not acceptance. Source correction preserves them outside this candidate.
Bazel lock update passed with no MODULE lock delta; Cargo lock registers the
new candidate. Independent review and final integrated producer/core witnesses
remain required. No deployment, M2 record change or acceptance transfer.
