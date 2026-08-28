//! Reference external-reviewer daemon binary.
//!
//! Two modes:
//!
//! ```text
//! codex-external-reviewer-daemon --socket PATH --rules RULES.json
//! codex-external-reviewer-daemon --socket PATH --profiles PROFILES.json
//! ```
//!
//! `--rules` serves deterministic fixture behaviors (test/qualification).
//! `--profiles` loads and validates a `codex.review.profiles.v1` bundle once
//! at startup and derives every decision by evaluating occurrences against
//! the applicable profile plus the evidence supplied in each request. A
//! malformed or untrusted profiles file is a startup failure.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use codex_external_reviewer::DaemonConfig;
use codex_external_reviewer::ProfileReviewer;
use codex_external_reviewer::ProfileStore;
use codex_external_reviewer::ProfilesFileV1;
use codex_external_reviewer::ReferenceReviewer;

fn usage() -> &'static str {
    "usage: codex-external-reviewer-daemon --socket PATH (--rules RULES.json | --profiles PROFILES.json)"
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    let mut socket = None;
    let mut rules = None;
    let mut profiles = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--rules" => rules = args.next().map(PathBuf::from),
            "--profiles" => profiles = args.next().map(PathBuf::from),
            _ => {
                eprintln!("unknown argument: {arg}\n{}", usage());
                return ExitCode::from(2);
            }
        }
    }
    let Some(socket) = socket else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
    match (rules, profiles) {
        (Some(rules), None) => serve_fixture(socket, rules).await,
        (None, Some(profiles)) => serve_profiles(socket, profiles).await,
        _ => {
            eprintln!(
                "exactly one of --rules or --profiles is required\n{}",
                usage()
            );
            ExitCode::from(2)
        }
    }
}

async fn serve_fixture(socket: PathBuf, rules: PathBuf) -> ExitCode {
    let config: DaemonConfig = match std::fs::read_to_string(&rules)
        .map_err(|error| format!("failed to read {}: {error}", rules.display()))
        .and_then(|text| {
            serde_json::from_str(&text)
                .map_err(|error| format!("failed to parse {}: {error}", rules.display()))
        }) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let reviewer = Arc::new(ReferenceReviewer::new(config));
    match reviewer.serve(&socket).await {
        Ok(handle) => {
            eprintln!(
                "codex-external-reviewer-daemon listening on {}",
                socket.display()
            );
            // Serve until killed; aborting the runtime stops the accept loop.
            let _ = handle.await;
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("failed to bind {}: {error}", socket.display());
            ExitCode::FAILURE
        }
    }
}

async fn serve_profiles(socket: PathBuf, profiles: PathBuf) -> ExitCode {
    let store = match ProfilesFileV1::load_from_file(&profiles) {
        Ok(file) => ProfileStore::new(file),
        Err(error) => {
            eprintln!("invalid profiles: {error}");
            return ExitCode::from(2);
        }
    };
    let reviewer = Arc::new(ProfileReviewer::new(store));
    match reviewer.serve(&socket).await {
        Ok(handle) => {
            eprintln!(
                "codex-external-reviewer-daemon listening on {}",
                socket.display()
            );
            let _ = handle.await;
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("failed to bind {}: {error}", socket.display());
            ExitCode::FAILURE
        }
    }
}
