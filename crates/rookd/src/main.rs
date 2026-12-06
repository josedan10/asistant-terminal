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
    /// Install or remove the background service (launchd on macOS, systemd user unit on Linux).
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Serve the rook-context code-nav tools (MCP over stdio) for one project. Agents start this;
    /// it needs no running daemon.
    ContextMcp {
        /// Project root: the tools only see in-scope files below it.
        #[arg(long)]
        root: std::path::PathBuf,
    },
    /// Carry one Claude Code session's permission prompts to the daemon's approvals inbox (MCP over
    /// stdio). Claude starts this through `--permission-prompt-tool`.
    PermissionMcp {
        #[arg(long)]
        socket: std::path::PathBuf,
        #[arg(long)]
        session: String,
        /// Proves the caller is that session's agent; the daemon made it up at launch.
        #[arg(long)]
        secret: String,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Write the service file and start it at login.
    Install {
        /// Print the file and commands without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Stop and remove the service.
    Uninstall {
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Cmd::PermissionMcp {
        socket,
        session,
        secret,
    } = &cli.cmd
    {
        return match rookd::permission_mcp::run(socket, session, secret) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rookd: permission-mcp: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if let Cmd::ContextMcp { root } = &cli.cmd {
        return context_mcp(root);
    }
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
        Cmd::Service { action } => service(&paths, action),
        Cmd::ContextMcp { .. } | Cmd::PermissionMcp { .. } => {
            unreachable!("handled before resolving paths")
        }
    }
}

fn context_mcp(root: &std::path::Path) -> ExitCode {
    use rook_context::{mcp::Server, scope::Scope};
    let scope = match Scope::new(root) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rookd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    match Server::new(scope).serve(stdin, stdout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rookd: context-mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn service(paths: &Paths, action: ServiceAction) -> ExitCode {
    use rookd::service::{self, Platform, Spec};
    let Some(platform) = Platform::current() else {
        eprintln!("rookd: no service manager support on this platform");
        return ExitCode::FAILURE;
    };
    let spec = (|| -> anyhow::Result<Spec> {
        let user_home = std::path::PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?,
        );
        Ok(Spec {
            // The path is canonicalized and `check_exe` below refuses binaries other users could
            // replace, so the service never runs an attacker-controlled file.
            // reason: service file must name this binary; guarded by check_exe. review-by: 2027-05-30
            // nosemgrep: rust.lang.security.current-exe.current-exe
            exe: std::env::current_exe()?.canonicalize()?,
            rook_home: std::env::var_os("ROOK_HOME").map(Into::into),
            log: paths.logs().join("rookd.log"),
            uid: service::owner_uid(&user_home)?,
            user_home,
        })
    })();
    let spec = match spec {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rookd: {e:#}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = service::check_exe(&spec.exe) {
        eprintln!("rookd: {e:#}");
        return ExitCode::FAILURE;
    }
    let plan = service::plan(platform, &spec);
    let (install, dry_run) = match action {
        ServiceAction::Install { dry_run } => (true, dry_run),
        ServiceAction::Uninstall { dry_run } => (false, dry_run),
    };
    if dry_run {
        print!("{}", service::describe(&plan, install));
        return ExitCode::SUCCESS;
    }
    let result = if install {
        paths
            .ensure()
            .map_err(anyhow::Error::from)
            .and_then(|()| service::install(&plan))
    } else {
        service::uninstall(&plan)
    };
    match result {
        Ok(()) => {
            println!(
                "rookd service {} ({})",
                if install { "installed" } else { "removed" },
                plan.path.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rookd: {e:#}");
            ExitCode::FAILURE
        }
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
