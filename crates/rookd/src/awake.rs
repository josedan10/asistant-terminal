//! Keep-awake (R12): hold a sleep inhibitor while at least one session runs; release it at zero.

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

/// Something that can prevent idle sleep.
pub trait Inhibitor: Send {
    fn acquire(&mut self);
    fn release(&mut self);
}

/// Reference-counted keep-awake shared by all sessions.
pub struct KeepAwake {
    inner: Mutex<(usize, Box<dyn Inhibitor>)>,
}

impl KeepAwake {
    pub fn new(inhibitor: Box<dyn Inhibitor>) -> Self {
        Self {
            inner: Mutex::new((0, inhibitor)),
        }
    }

    /// Platform default: `caffeinate` on macOS, a no-op elsewhere for now.
    pub fn platform() -> Self {
        if cfg!(target_os = "macos") {
            Self::new(Box::new(Caffeinate::default()))
        } else {
            Self::new(Box::new(Noop))
        }
    }

    pub fn session_started(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.0 += 1;
        if g.0 == 1 {
            g.1.acquire();
        }
    }

    pub fn session_ended(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 == 0 {
            return;
        }
        g.0 -= 1;
        if g.0 == 0 {
            g.1.release();
        }
    }

    pub fn active(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).0
    }
}

pub struct Noop;

impl Inhibitor for Noop {
    fn acquire(&mut self) {}
    fn release(&mut self) {}
}

/// macOS: `caffeinate -i -w <rookd pid>` prevents idle sleep and exits by itself if rookd dies.
#[derive(Default)]
pub struct Caffeinate {
    child: Option<Child>,
}

impl Inhibitor for Caffeinate {
    fn acquire(&mut self) {
        if self.child.is_some() {
            return;
        }
        match Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => self.child = Some(c),
            Err(e) => tracing::warn!(error = %e, "keep-awake unavailable"),
        }
    }

    fn release(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Caffeinate {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Counts {
        held: AtomicIsize,
        acquires: AtomicUsize,
    }

    struct Fake(Arc<Counts>);

    impl Inhibitor for Fake {
        fn acquire(&mut self) {
            self.0.held.fetch_add(1, Ordering::SeqCst);
            self.0.acquires.fetch_add(1, Ordering::SeqCst);
        }
        fn release(&mut self) {
            self.0.held.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn held_while_any_session_runs_and_released_at_zero() {
        let c = Arc::new(Counts::default());
        let k = KeepAwake::new(Box::new(Fake(c.clone())));
        k.session_started();
        k.session_started();
        assert_eq!(c.held.load(Ordering::SeqCst), 1, "acquired once");
        k.session_ended();
        assert_eq!(c.held.load(Ordering::SeqCst), 1, "still one session");
        k.session_ended();
        assert_eq!(c.held.load(Ordering::SeqCst), 0, "released at zero");
        k.session_ended(); // extra end is ignored
        assert_eq!(c.held.load(Ordering::SeqCst), 0);
        assert_eq!(k.active(), 0);
        k.session_started();
        assert_eq!(c.acquires.load(Ordering::SeqCst), 2, "re-acquired");
    }
}
