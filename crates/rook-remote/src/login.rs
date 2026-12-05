//! `rook-remote login`: sign in with GitHub in the browser, then answer a TOTP code.
//!
//! Everything blocks, so the binary runs it with `spawn_blocking`.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use rook_auth::callback::{CallbackError, Loopback};
use rook_auth::gotrue::AuthError;
use rook_auth::pkce::Pkce;
use rook_auth::{Client, Session};

use crate::session::{SessionError, Stored, save};

#[derive(thiserror::Error, Debug)]
pub enum LoginError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Callback(#[from] CallbackError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("no random source for the sign-in")]
    Random,
    #[error("could not read your answer")]
    Input,
    #[error("too many wrong codes")]
    TooManyTries,
}

pub struct Options<'a> {
    pub supabase_url: &'a str,
    pub anon_key: &'a str,
    pub session_file: &'a Path,
    /// Try to open the browser (the URL is always printed too).
    pub open_browser: bool,
    pub timeout: Duration,
}

const TRIES: usize = 3;

pub fn run(
    opts: &Options<'_>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), LoginError> {
    let client = Client::new(opts.supabase_url, opts.anon_key)?;
    let pkce = Pkce::generate().map_err(|_| LoginError::Random)?;
    let loopback = Loopback::bind()?;
    let url = client.authorize_url("github", &loopback.redirect_uri(), &pkce.challenge);
    let _ = writeln!(out, "Open this address to sign in with GitHub:\n{url}");
    if opts.open_browser {
        open_browser(&url);
    }
    let _ = writeln!(out, "Waiting for the browser...");
    let code = loopback.wait_for_code(opts.timeout)?;
    let first = client.exchange_code(&code, &pkce.verifier)?;
    let second = second_factor(&client, &first, input, out)?;
    save(
        opts.session_file,
        &Stored::new(opts.supabase_url, opts.anon_key, &second),
    )?;
    let _ = writeln!(out, "Signed in. Try: rook-remote computers");
    Ok(())
}

fn second_factor(
    client: &Client,
    s: &Session,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Session, LoginError> {
    let factor = match client.verified_totp(&s.access_token)? {
        Some(id) => id,
        None => {
            let e = client.enroll_totp(&s.access_token, "Rook")?;
            let _ = writeln!(
                out,
                "Add Rook to your authenticator app (one time only).\n  secret: {}\n  or open: {}",
                e.secret, e.uri
            );
            e.factor_id
        }
    };
    for _ in 0..TRIES {
        let _ = write!(out, "Six-digit code from your authenticator app: ");
        let _ = out.flush();
        let mut line = String::new();
        if input.read_line(&mut line).map_err(|_| LoginError::Input)? == 0 {
            return Err(LoginError::Input);
        }
        match client.verify_totp(&s.access_token, &factor, &line) {
            Ok(done) => return Ok(done),
            Err(AuthError::Refused(why)) => {
                let _ = writeln!(out, "That did not work ({why}). Try again.");
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(LoginError::TooManyTries)
}

/// Best effort: the address is already printed, so a failure here costs nothing.
fn open_browser(url: &str) {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    };
    let _ = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
