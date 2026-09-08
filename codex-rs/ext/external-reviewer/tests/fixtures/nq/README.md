# NQ receipt fixtures (canonical)

These receipts are real, sealed `nq.receipt.v1` artifacts produced by the
authoritative NQ `nq-monitor verify` CLI (NQ classic repository,
`crates/nq-core` claim registry, evaluator binding `claim_registry` version
2) from the `witness_*.json` packets committed alongside them. They are not
hand-written mock-ups; every `content_hash` is NQ's own JCS-sealed receipt
identity.

Regeneration (from this directory, with an `nq-monitor` binary built from
the NQ classic repository):

```sh
NQ=/path/to/nq-monitor
$NQ verify --claim repo_clean --subject repo:codex-test \
    --witness witness_git_status_clean.json \
    --receipt receipt_repo_clean_verified.json --format json
$NQ verify --claim repo_clean --subject repo:codex-test \
    --witness witness_git_status_dirty.json \
    --receipt receipt_repo_clean_not_verified.json --format json
$NQ verify --claim repo_clean --subject repo:codex-test \
    --witness witness_git_status_clean_stale.json \
    --receipt receipt_repo_clean_verified_stale.json --format json
$NQ verify --claim repo_clean --subject repo:other \
    --witness witness_git_status_clean_other_subject.json \
    --receipt receipt_repo_clean_other_subject.json --format json
# No applicable witness for the requested subject -> needs_more_evidence:
$NQ verify --claim repo_clean --subject repo:codex-test \
    --witness witness_git_status_clean_other_subject.json \
    --receipt receipt_repo_clean_needs_more_evidence.json --format json
```

The `codex-core` end-to-end suite consumes byte-identical mirrors under
`codex-rs/core/tests/fixtures/nq/`; re-mirror after any regeneration.
