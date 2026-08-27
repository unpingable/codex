fn main() {
    if let Err(error) = codex_linux_atomic_publication_helper::run_helper() {
        eprintln!("atomic publication helper failed: {error}");
        std::process::exit(1);
    }
}
