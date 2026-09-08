//! Modern NQ-ng replay adapter. NQ owns factual evaluation; Codex owns subject,
//! freshness and admissibility. Trusted local custody and explicit pins are
//! prerequisites. No classic parser, fallback, or duplicate evaluator exists.
use crate::evidence::EVIDENCE_SCHEMA_V1;
use crate::evidence::EvidenceError;
use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

pub const NQ_RECEIPTS_SCHEMA_V1: &str = "codex.review.nq-ng-executions.v1";
pub const NQ_RECEIPT_SCHEMA_V1: &str = "nq.repository_state.execution.v1";
pub const NQ_SOURCE_ID: &str = "nq-ng";
pub const NQ_SUBJECT_TYPE: &str = "nq.repository_subject";
const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Operator-selected dependency pins, never inferred from the input artifact.
#[derive(Clone, Debug)]
pub struct NqVerifier {
    pub executable: PathBuf,
    pub executable_sha256: String,
    pub producer_sha256: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqReceiptsFileV1 {
    schema: String,
    executions: Vec<String>,
}
fn error(message: impl Into<String>) -> EvidenceError {
    EvidenceError::new(message.into())
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
impl NqReceiptsFileV1 {
    pub fn from_json(text: &str) -> Result<Self, EvidenceError> {
        if text.len() as u64 > MAX_BYTES {
            return Err(error("oversized NQ bundle"));
        }
        let file: Self =
            serde_json::from_str(text).map_err(|e| error(format!("malformed NQ bundle: {e}")))?;
        if file.schema != NQ_RECEIPTS_SCHEMA_V1 || file.executions.len() > 32 {
            return Err(error("unsupported NQ bundle schema or cardinality"));
        }
        Ok(file)
    }
    pub fn load_from_file(path: &Path) -> Result<Self, EvidenceError> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| error(format!("open bounded NQ bundle: {e}")))?;
        let metadata = file.metadata().map_err(|e| error(e.to_string()))?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.len() > MAX_BYTES
        {
            return Err(error("NQ bundle must be a bounded owned regular file"));
        }
        let mut text = String::new();
        file.take(MAX_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|e| error(e.to_string()))?;
        Self::from_json(&text)
    }
    pub fn into_evidence_set(&self, verifier: &NqVerifier) -> Result<EvidenceSetV1, EvidenceError> {
        adapt_nq_receipts(self, verifier)
    }
}
impl NqVerifier {
    fn replay(&self, artifact: &str) -> Result<serde_json::Value, EvidenceError> {
        let executable = crate::nq_replayer::PinnedReplayer::snapshot(
            &self.executable,
            &self.executable_sha256,
        )?;
        let mut input = tempfile::NamedTempFile::new().map_err(|e| error(e.to_string()))?;
        input
            .write_all(artifact.as_bytes())
            .map_err(|e| error(e.to_string()))?;
        let output = tempfile::tempfile().map_err(|e| error(e.to_string()))?;
        let mut reader = output.try_clone().map_err(|e| error(e.to_string()))?;
        let mut child = Command::new(executable.path())
            .args(["repository-state", "replay", "--artifact"])
            .arg(input.path())
            .arg("--producer-sha256")
            .arg(&self.producer_sha256)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| error(format!("NQ replayer unavailable: {e}")))?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(|e| error(e.to_string()))? {
                if !status.success() {
                    return Err(error("NQ replay refused exact artifact"));
                }
                break;
            }
            if started.elapsed() > Duration::from_secs(10)
                || reader.metadata().map_err(|e| error(e.to_string()))?.len() > MAX_BYTES
            {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error("NQ replay exceeded deadline/output bound"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        reader.rewind().map_err(|e| error(e.to_string()))?;
        let mut bytes = Vec::new();
        reader
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| error(e.to_string()))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(error("NQ output exceeded bound"));
        }
        let reopened: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| error(e.to_string()))?;
        let input: serde_json::Value =
            serde_json::from_str(artifact).map_err(|e| error(e.to_string()))?;
        if input != reopened || reopened["schema"] != NQ_RECEIPT_SCHEMA_V1 {
            return Err(error("NQ replay output differs from input"));
        }
        Ok(reopened)
    }
}
pub fn adapt_nq_receipts(
    file: &NqReceiptsFileV1,
    verifier: &NqVerifier,
) -> Result<EvidenceSetV1, EvidenceError> {
    let mut items = Vec::new();
    let mut ids = Vec::new();
    for artifact in &file.executions {
        let execution = verifier.replay(artifact)?;
        let string = |value: &serde_json::Value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| error("missing replayed string"))
        };
        let id = string(&execution["content_digest"])?;
        ids.push(id.clone());
        let value = match execution["disposition"]["state"].as_str() {
            Some("clean") => true,
            Some("changes_present") => false,
            Some("not_established") => continue,
            _ => return Err(error("unsupported NQ disposition")),
        };
        let observed_at = time::OffsetDateTime::parse(
            &string(&execution["evidence"]["ended_at"])?,
            &time::format_description::well_known::Rfc3339,
        )
        .map_err(|e| error(e.to_string()))?
        .unix_timestamp();
        items.push(EvidenceItemV1 {
            fact_id: "nq.repository_clean_in_scope".into(),
            subject: Some(SubjectV1 {
                subject_type: NQ_SUBJECT_TYPE.into(),
                subject_id: string(&execution["evidence"]["subject_identity"])?,
            }),
            value: EvidenceValueV1::Bool(value),
            source_id: NQ_SOURCE_ID.into(),
            observed_at,
            receipt_id: Some(id),
            qualifier_id: Some(string(&execution["profile"])?),
            qualifier_revision: Some(string(&execution["evaluator_source"])?),
        });
    }
    items.sort_by_key(|item| {
        (
            item.subject.as_ref().map(|s| s.subject_id.clone()),
            item.receipt_id.clone(),
        )
    });
    items.dedup();
    ids.sort();
    let set = EvidenceSetV1 {
        schema: EVIDENCE_SCHEMA_V1.into(),
        evidence_set_id: format!("nq-ng-executions:{}", sha(ids.join("\n").as_bytes())),
        items,
    };
    set.validate()?;
    Ok(set)
}
#[cfg(test)]
#[path = "nq_adapter_tests.rs"]
mod tests;
