//! Reference external-reviewer daemon binary.
//!
//! Reads a [`DaemonConfig`] JSON document and serves it on a Unix socket
//! until terminated:
//!
//! ```text
//! codex-external-reviewer-daemon --socket /path/to/reviewer.sock --rules /path/to/rules.json
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use codex_external_reviewer::DaemonConfig;
use codex_external_reviewer::ReferenceReviewer;

fn usage() -> &'static str {
    "usage: codex-external-reviewer-daemon --socket PATH --rules RULES.json"
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    let mut socket = None;
    let mut rules = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--rules" => rules = args.next().map(PathBuf::from),
            _ => {
                eprintln!("unknown argument: {arg}\n{}", usage());
                return ExitCode::from(2);
            }
        }
    }
    let (Some(socket), Some(rules)) = (socket, rules) else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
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
