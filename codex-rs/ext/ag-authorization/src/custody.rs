//! Durable client custody for authorization requests with unresolved results.
//!
//! A request is synced as `*.pending.json` before the socket send. The pending
//! record remains after timeout, cancellation, transport failure, or malformed
//! response, and a cross-process claim fence prevents any fresh occurrence
//! while one exists. Only exact read-only reconciliation or a validated direct
//! response moves it to a terminal historical filename.

use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::path::PathBuf;

use crate::client::AuthorizationTransportError;
use crate::protocol::AuthorizationLookupResponseV1;
use crate::protocol::AuthorizationRequestV1;
use crate::protocol::AuthorizationResponseV1;

const LOCK_FILE: &str = ".authorization-custody.lock";
const PENDING_SUFFIX: &str = ".pending.json";

pub(crate) struct PendingRequestCustody {
    directory: PathBuf,
    occurrence_id: String,
    pending_path: PathBuf,
    request_bytes: Vec<u8>,
}

fn validate_directory(path: &Path) -> Result<(), AuthorizationTransportError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "authorization custody directory {} is unavailable: {error}",
            path.display()
        ))
    })?;
    let euid = unsafe { libc::geteuid() };
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(AuthorizationTransportError::new(format!(
            "authorization custody path {} is not a real directory",
            path.display()
        )));
    }
    if metadata.uid() != euid {
        return Err(AuthorizationTransportError::new(format!(
            "authorization custody directory {} is owned by uid {}, expected {euid}",
            path.display(),
            metadata.uid()
        )));
    }
    if metadata.mode() & 0o7777 != 0o700 {
        return Err(AuthorizationTransportError::new(format!(
            "authorization custody directory {} must have mode exactly 0700",
            path.display()
        )));
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), AuthorizationTransportError> {
    std::fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to sync authorization custody directory: {error}"
            ))
        })
}

fn write_new_synced(path: &Path, bytes: &[u8]) -> Result<(), AuthorizationTransportError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to create authorization custody record {}: {error}",
                path.display()
            ))
        })?;
    file.write_all(bytes).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "failed to write authorization custody record {}: {error}",
            path.display()
        ))
    })?;
    file.sync_all().map_err(|error| {
        AuthorizationTransportError::new(format!(
            "failed to sync authorization custody record {}: {error}",
            path.display()
        ))
    })
}

fn with_claim_lock<T>(
    directory: &Path,
    operation: impl FnOnce() -> Result<T, AuthorizationTransportError>,
) -> Result<T, AuthorizationTransportError> {
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(directory.join(LOCK_FILE))
        .map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to open authorization custody claim fence: {error}"
            ))
        })?;
    let result = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    if result != 0 {
        return Err(AuthorizationTransportError::new(format!(
            "failed to acquire authorization custody claim fence: {}",
            std::io::Error::last_os_error()
        )));
    }
    operation()
}

fn pending_paths(directory: &Path) -> Result<Vec<PathBuf>, AuthorizationTransportError> {
    let mut pending = std::fs::read_dir(directory)
        .map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to inspect authorization custody directory: {error}"
            ))
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(PENDING_SUFFIX))
        })
        .collect::<Vec<_>>();
    pending.sort();
    Ok(pending)
}

impl PendingRequestCustody {
    pub(crate) fn claim(
        directory: &Path,
        request: &AuthorizationRequestV1,
        request_bytes: &[u8],
    ) -> Result<Self, AuthorizationTransportError> {
        validate_directory(directory)?;
        let occurrence_id = request.occurrence.authorization_occurrence_id.clone();
        uuid::Uuid::parse_str(&occurrence_id).map_err(|_| {
            AuthorizationTransportError::new(
                "authorization occurrence id is not a UUID and cannot name custody",
            )
        })?;
        let pending_path = directory.join(format!("{occurrence_id}{PENDING_SUFFIX}"));
        with_claim_lock(directory, || {
            let terminal_prefix = format!("{occurrence_id}.");
            let has_terminal = std::fs::read_dir(directory)
                .map_err(|error| {
                    AuthorizationTransportError::new(format!(
                        "failed to inspect authorization custody directory: {error}"
                    ))
                })?
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().into_string().ok())
                .any(|name| name.starts_with(&terminal_prefix) && name.ends_with(".request.json"));
            if has_terminal {
                return Err(AuthorizationTransportError::occurrence_already_resolved(
                    format!(
                        "authorization occurrence {occurrence_id} already has terminal custody"
                    ),
                ));
            }
            let pending = pending_paths(directory)?;
            if let Some(prior) = pending.first() {
                return Err(AuthorizationTransportError::prior_outcome_unknown(format!(
                    "authorization result remains unknown for {}",
                    prior.display()
                )));
            }
            write_new_synced(&pending_path, request_bytes)?;
            sync_directory(directory)
        })?;
        Ok(Self {
            directory: directory.to_path_buf(),
            occurrence_id,
            pending_path,
            request_bytes: request_bytes.to_vec(),
        })
    }

    pub(crate) fn load_exact(
        directory: &Path,
        request: &AuthorizationRequestV1,
    ) -> Result<Self, AuthorizationTransportError> {
        validate_directory(directory)?;
        let occurrence_id = request.occurrence.authorization_occurrence_id.clone();
        uuid::Uuid::parse_str(&occurrence_id).map_err(|_| {
            AuthorizationTransportError::new(
                "authorization occurrence id is not a UUID and cannot name custody",
            )
        })?;
        let pending_path = directory.join(format!("{occurrence_id}{PENDING_SUFFIX}"));
        let metadata = std::fs::symlink_metadata(&pending_path).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "pending authorization request {} is unavailable: {error}",
                pending_path.display()
            ))
        })?;
        let euid = unsafe { libc::geteuid() };
        if !metadata.file_type().is_file()
            || metadata.uid() != euid
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(AuthorizationTransportError::new(format!(
                "pending authorization request {} is not a mode-0600 euid-owned regular file",
                pending_path.display()
            )));
        }
        let bytes = std::fs::read(&pending_path).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "pending authorization request {} is unavailable: {error}",
                pending_path.display()
            ))
        })?;
        let stored: AuthorizationRequestV1 = serde_json::from_slice(&bytes).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "pending authorization request {} is malformed: {error}",
                pending_path.display()
            ))
        })?;
        if stored != *request {
            return Err(AuthorizationTransportError::new(
                "pending authorization request does not match the exact reconciliation request",
            ));
        }
        Ok(Self {
            directory: directory.to_path_buf(),
            occurrence_id,
            pending_path,
            request_bytes: bytes,
        })
    }

    fn publish<T: serde::Serialize>(
        &self,
        suffix: &str,
        value: &T,
    ) -> Result<(), AuthorizationTransportError> {
        let bytes = serde_json::to_vec(value).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to serialize authorization custody resolution: {error}"
            ))
        })?;
        with_claim_lock(&self.directory, || {
            let resolution = self
                .directory
                .join(format!("{}.{suffix}.json", self.occurrence_id));
            match std::fs::read(&resolution) {
                Ok(existing) if existing == bytes => {}
                Ok(_) => {
                    return Err(AuthorizationTransportError::new(
                        "authorization custody resolution already exists with different bytes",
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    write_new_synced(&resolution, &bytes)?;
                    sync_directory(&self.directory)?;
                }
                Err(error) => {
                    return Err(AuthorizationTransportError::new(format!(
                        "failed to inspect authorization custody resolution: {error}"
                    )));
                }
            }
            let historical = self
                .directory
                .join(format!("{}.{}.request.json", self.occurrence_id, suffix));
            match std::fs::rename(&self.pending_path, &historical) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let existing = std::fs::read(&historical).map_err(|history_error| {
                        AuthorizationTransportError::new(format!(
                            "failed to verify finalized authorization request custody: {history_error}"
                        ))
                    })?;
                    if existing != self.request_bytes {
                        return Err(AuthorizationTransportError::new(
                            "finalized authorization request custody has different bytes",
                        ));
                    }
                }
                Err(error) => {
                    return Err(AuthorizationTransportError::new(format!(
                        "failed to finalize pending authorization custody: {error}"
                    )));
                }
            }
            sync_directory(&self.directory)
        })
    }

    pub(crate) fn resolve_decision(
        &self,
        response: &AuthorizationResponseV1,
    ) -> Result<(), AuthorizationTransportError> {
        self.publish("resolved", response)
    }

    pub(crate) fn resolve_not_found(
        &self,
        response: &AuthorizationLookupResponseV1,
    ) -> Result<(), AuthorizationTransportError> {
        self.publish("not-found", response)
    }
}
