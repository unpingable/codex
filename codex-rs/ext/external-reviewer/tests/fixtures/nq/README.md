# NQ-ng repository-state fixtures

These active receipt-named files now contain exact canonical
`nq.repository_state.execution.v1` artifacts, not classic receipts.
`modern-producer.json` records the producing executable/source identity,
subject and exact artifact digests. Both crate and core fixture copies are
regenerated together.

From the repository root:

```sh
python3 qualification/classic-retirement/generate_modern_fixtures.py --nq /absolute/pinned/nq --sha256 sha256:EXACT_ACCEPTED_BINARY_DIGEST
NQ_NG_REPLAYER=/absolute/pinned/nq just test -p codex-external-reviewer
```

The replayer path is explicit and its digest must match the separately admitted
fixture manifest. There is no executable discovery or fallback. Successful
replay checks canonical bytes, subject, source identity and disposition in NQ.
Codex does not reevaluate Git testimony. Input provenance still requires trusted
local custody; hashes are not signatures.

Clean covers Git's tracked/untracked status response, excludes ignored data,
refuses submodules and index suppression flags, and implies no future worktree
stability. The stale-named fixture is the same historical observation evaluated
after expiry by a consuming policy; timestamps are not edited to manufacture age.

Historical `witness_*.json` files, where present, are preserved as comparison
artifacts and explicit unsupported-input rejection specimens only. They are not
generators or inputs to modern qualification. Original receipt hashes and
primary source bytes remain preserved by CANDIDATE_ADMISSION evidence.
