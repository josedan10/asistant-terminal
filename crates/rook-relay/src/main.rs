use clap::Parser;

/// Rook cloud relay: daemon WSS and remote MCP endpoint (Phase 0 stub).
#[derive(Parser)]
#[command(name = "rook-relay", version, about)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
    println!(
        "rook-relay {} — not implemented yet (Phase 0 stub)",
        env!("CARGO_PKG_VERSION")
    );
}
