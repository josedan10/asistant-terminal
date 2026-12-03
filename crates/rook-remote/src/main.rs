//! `rook-remote`: watch a computer's agents from anywhere and answer what they ask.
//!
//! ```text
//! export ROOK_REMOTE_RELAY=wss://relay.example.com
//! export ROOK_REMOTE_TOKEN=...            # or --token-file, a private file
//! rook-remote computers
//! rook-remote watch my-mac
//! rook-remote approve my-mac <approval-id>
//! ```

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use rook_protocol::{RemoteCommand, ServerMsg};
use rook_remote::board::Board;
use rook_remote::render;
use rook_remote::token;
use rook_remote::viewer::{Viewer, pick};

#[derive(Parser)]
#[command(name = "rook-remote", version, about)]
struct Cli {
    /// The relay, e.g. wss://relay.example.com.
    #[arg(long, env = "ROOK_REMOTE_RELAY", global = true)]
    relay: Option<String>,
    /// A file holding your access token (mode 600). The environment variable ROOK_REMOTE_TOKEN
    /// works too; the token is never taken from the command line.
    #[arg(long, global = true)]
    token_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List your computers.
    Computers,
    /// Show a computer's sessions and keep them current.
    Watch {
        /// A computer's id or name.
        computer: String,
        /// Print the board once and exit.
        #[arg(long)]
        once: bool,
    },
    /// Allow a waiting permission request once.
    Approve { computer: String, approval: String },
    /// Deny a waiting permission request.
    Deny { computer: String, approval: String },
    /// Ask a session to stop.
    Stop { computer: String, session: String },
    /// Kill a session now.
    Kill { computer: String, session: String },
    /// The kill switch: stop every running session on a computer.
    StopAll { computer: String },
}

#[tokio::main]
async fn main() {
    if let Err(e) = run(Cli::parse()).await {
        eprintln!("rook-remote: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let relay = cli
        .relay
        .context("no relay: set ROOK_REMOTE_RELAY or pass --relay")?;
    let tok = token::load(
        cli.token_file.as_deref(),
        std::env::var("ROOK_REMOTE_TOKEN").ok().as_deref(),
    )?;
    let mut viewer = Viewer::connect(&relay, &tok).await?;
    let computers = viewer.computers().await?;

    let (computer, command) = match cli.command {
        Cmd::Computers => {
            print!("{}", render::computers(&computers));
            return Ok(());
        }
        Cmd::Watch { computer, once } => {
            let id = pick(&computers, &computer)?.computer_id.clone();
            return watch(&mut viewer, &id, once).await;
        }
        Cmd::Approve { computer, approval } => (
            computer,
            RemoteCommand::Approve {
                approval_id: approval,
            },
        ),
        Cmd::Deny { computer, approval } => (
            computer,
            RemoteCommand::Deny {
                approval_id: approval,
            },
        ),
        Cmd::Stop { computer, session } => (
            computer,
            RemoteCommand::Stop {
                session_id: session,
            },
        ),
        Cmd::Kill { computer, session } => (
            computer,
            RemoteCommand::Kill {
                session_id: session,
            },
        ),
        Cmd::StopAll { computer } => (computer, RemoteCommand::StopAll),
    };
    let id = pick(&computers, &computer)?.computer_id.clone();
    let kind = command.kind();
    viewer.command(&id, command).await?;
    println!("{kind}: done");
    Ok(())
}

async fn watch(viewer: &mut Viewer, computer_id: &str, once: bool) -> Result<()> {
    viewer.watch(computer_id).await?;
    let mut board = Board::default();
    loop {
        let msg = tokio::select! {
            m = viewer.next() => m?,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        if let ServerMsg::Error { message, .. } = &msg {
            anyhow::bail!("the relay refused: {}", render::clean(message));
        }
        if !board.apply(computer_id, &msg) {
            continue;
        }
        if once && board.has_snapshot() {
            // The cached approvals follow the snapshot straight away; give them a moment.
            while let Ok(Ok(m)) =
                tokio::time::timeout(Duration::from_millis(400), viewer.next()).await
            {
                board.apply(computer_id, &m);
            }
            print_board(&board);
            return Ok(());
        }
        if !once {
            print_board(&board);
        }
    }
}

fn print_board(board: &Board) {
    println!("--");
    print!("{}", render::board(&board.cards()));
    for a in board.approvals() {
        println!("{}", render::approval_line(a));
    }
}
