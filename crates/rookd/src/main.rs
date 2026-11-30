use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use rookd::client::Client;
use rookd::daemon::{self, RunError};
use rookd::paths::Paths;
use serde_json::{Value, json};

/// Rook background daemon: owns agent sessions and serves them to local clients.
#[derive(Parser)]
#[command(name = "rookd", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the daemon in the foreground (launchd/systemd run this).
    Run,
    /// Show whether the daemon is running.
    Status,
    /// Ask the running daemon to shut down.
    Stop,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let paths = match Paths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rookd: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cli.cmd {
        Cmd::Run => run(&paths),
        Cmd::Status => status(&paths),
        Cmd::Stop => stop(&paths),
    }
}

fn run(paths: &Paths) -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .init();
    match daemon::run(paths) {
        Ok(()) => ExitCode::SUCCESS,
        Err(RunError::AlreadyRunning) => {
            eprintln!("rookd: already running");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("rookd: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn connect(paths: &Paths) -> Option<Client> {
    Client::connect_hello(&paths.socket()).ok()
}

fn status(paths: &Paths) -> ExitCode {
    let Some(mut client) = connect(paths) else {
        println!("rookd is not running");
        return ExitCode::FAILURE;
    };
    match client.call("daemon.status", Value::Null) {
        Ok(s) => {
            println!(
                "rookd {} running (pid {}, uptime {}s, sessions {})",
                s["version"].as_str().unwrap_or("?"),
                s["pid"],
                s["uptimeMs"].as_u64().unwrap_or(0) / 1000,
                s["sessions"],
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rookd: {e}");
            ExitCode::FAILURE
        }
    }
}

fn stop(paths: &Paths) -> ExitCode {
    let Some(mut client) = connect(paths) else {
        println!("rookd is not running");
        return ExitCode::FAILURE;
    };
    if let Err(e) = client.call("daemon.shutdown", json!({})) {
        eprintln!("rookd: {e}");
        return ExitCode::FAILURE;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while paths.socket().exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    if paths.socket().exists() {
        eprintln!("rookd: did not stop within 10s");
        return ExitCode::FAILURE;
    }
    println!("rookd stopped");
    ExitCode::SUCCESS
}
