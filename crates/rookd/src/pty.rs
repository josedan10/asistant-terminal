//! Process hosts with an explicit (already cleaned) environment:
//! - [`spawn`]: a fresh PTY via `portable-pty` (R7). The child becomes a session leader.
//! - [`spawn_piped`]: plain pipes for agents with a structured output mode.
//!
//! Either way the child leads its own process group, which `proctree` relies on to stop it.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

pub struct SpawnSpec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// The complete child environment; nothing else is inherited.
    pub env: BTreeMap<String, String>,
    pub rows: u16,
    pub cols: u16,
}

/// The running process behind a PTY. Keeps `portable-pty` out of the rest of the daemon.
pub trait PtyProcess: Send {
    /// Block until the process exits (true = success), then release the PTY.
    fn wait(self: Box<Self>) -> std::io::Result<bool>;
}

pub struct PtyChild {
    pub pid: u32,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub process: Box<dyn PtyProcess>,
}

struct Portable {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
}

impl PtyProcess for Portable {
    fn wait(mut self: Box<Self>) -> std::io::Result<bool> {
        let status = self.child.wait()?;
        drop(self.master);
        Ok(status.success())
    }
}

pub fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

pub fn spawn(spec: SpawnSpec) -> anyhow::Result<PtyChild> {
    let Some((program, args)) = spec.argv.split_first() else {
        anyhow::bail!("empty command");
    };
    let pair = native_pty_system().openpty(size(spec.rows, spec.cols))?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args);
    cmd.cwd(&spec.cwd);
    cmd.env_clear();
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave); // so the reader sees EOF once every process holding the tty exits
    let Some(pid) = child.process_id() else {
        anyhow::bail!("spawned child has no pid");
    };
    Ok(PtyChild {
        pid,
        reader: pair.master.try_clone_reader()?,
        writer: pair.master.take_writer()?,
        process: Box::new(Portable {
            child,
            master: pair.master,
        }),
    })
}

/// A structured-output child (R1, phase 2): stdout carries the agent's NDJSON, stderr its logs,
/// stdin is closed. It leads its own process group so a stop reaches everything it started.
pub struct PipedChild {
    pub pid: u32,
    pub stdout: Box<dyn Read + Send>,
    pub stderr: Box<dyn Read + Send>,
    pub process: Box<dyn PtyProcess>,
}

struct Piped(std::process::Child);

impl PtyProcess for Piped {
    fn wait(mut self: Box<Self>) -> std::io::Result<bool> {
        Ok(self.0.wait()?.success())
    }
}

pub fn spawn_piped(spec: SpawnSpec) -> anyhow::Result<PipedChild> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let Some((program, args)) = spec.argv.split_first() else {
        anyhow::bail!("empty command");
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        anyhow::bail!("child pipes missing");
    };
    Ok(PipedChild {
        pid: child.id(),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        process: Box::new(Piped(child)),
    })
}
