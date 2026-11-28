use clap::Parser;

/// Rook background daemon: sessions, PTY, store, runner, sync (Phase 0 stub).
#[derive(Parser)]
#[command(name = "rookd", version, about)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
    println!(
        "rookd {} — not implemented yet (Phase 0 stub)",
        env!("CARGO_PKG_VERSION")
    );
}
