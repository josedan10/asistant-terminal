//! The slice of Supabase's auth API (GoTrue) that sign-in needs: PKCE code exchange, refresh and
//! TOTP enrollment. Calls block; run them in `spawn_blocking` from async code.

use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(thiserror::Error, Debug)]
pub enum AuthError {
    #[error("the auth URL must use https (plain http is only allowed for localhost)")]
    Insecure,
    #[error("could not reach the auth server: {0}")]
    Network(String),
    #[error("the auth server refused: {0}")]
    Refused(String),
    #[error("the auth server sent something unexpected")]
    Unexpected,
}

const PLAIN: &str = "http://";

/// A signed-in session. The tokens are secrets: `Debug` never prints them.
#[derive(Clone, Deserialize)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    #[serde(default)]
    pub expires_at: u64,
}

impl Session {
    /// The assurance level the access token claims (`aal1`, or `aal2` after the authenticator
    /// code). Read without verifying: it only decides what to show, and the relay verifies.
    pub fn aal(&self) -> Option<String> {
        use base64::Engine as _;
        let payload = self.access_token.split('.').nth(1)?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .ok()?;
        let claims: Value = serde_json::from_slice(&bytes).ok()?;
        claims["aal"].as_str().map(str::to_string)
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// What the person scans or types into their authenticator app.
#[derive(Clone, Deserialize)]
pub struct Enrollment {
    pub factor_id: String,
    pub uri: String,
    pub secret: String,
}

impl fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Enrollment")
            .field("factor_id", &self.factor_id)
            .field("uri", &"<redacted>")
            .field("secret", &"<redacted>")
            .finish()
    }
}

pub struct Client {
    base: String,
    /// The project URL, for the data API next to the auth API.
    pub(crate) root: String,
    anon_key: String,
    agent: ureq::Agent,
}

/// The host part of `host[:port][/path]`, brackets kept for IPv6.
fn host_of(rest: &str) -> &str {
    let authority = rest.split('/').next().unwrap_or("");
    if authority.starts_with('[') {
        return authority.split_inclusive(']').next().unwrap_or("");
    }
    authority.split(':').next().unwrap_or("")
}

fn loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

impl Client {
    /// `project_url` is `https://<ref>.supabase.co`. The anon key is public by design.
    pub fn new(project_url: &str, anon_key: &str) -> Result<Self, AuthError> {
        let url = project_url.trim().trim_end_matches('/');
        let ok = url.starts_with("https://")
            || url
                .strip_prefix(PLAIN)
                .is_some_and(|rest| loopback(host_of(rest)));
        if !ok || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(AuthError::Insecure);
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        Ok(Self {
            base: format!("{url}/auth/v1"),
            root: url.to_string(),
            anon_key: anon_key.trim().to_string(),
            agent,
        })
    }

    /// Where to send the browser. GitHub's own screens follow from here.
    pub fn authorize_url(&self, provider: &str, redirect_uri: &str, challenge: &str) -> String {
        format!(
            "{}/authorize?provider={}&redirect_to={}&code_challenge={}&code_challenge_method=s256",
            self.base,
            encode(provider),
            encode(redirect_uri),
            encode(challenge)
        )
    }

    pub fn exchange_code(&self, code: &str, verifier: &str) -> Result<Session, AuthError> {
        let body = json!({ "auth_code": code, "code_verifier": verifier });
        self.session(self.post("/token?grant_type=pkce", None, &body)?)
    }

    pub fn refresh(&self, refresh_token: &str) -> Result<Session, AuthError> {
        let body = json!({ "refresh_token": refresh_token });
        self.session(self.post("/token?grant_type=refresh_token", None, &body)?)
    }

    /// Start enrolling an authenticator app. The factor is unusable until [`Client::verify_totp`].
    pub fn enroll_totp(&self, access_token: &str, name: &str) -> Result<Enrollment, AuthError> {
        let body = json!({ "factor_type": "totp", "friendly_name": name });
        let v = self.post("/factors", Some(access_token), &body)?;
        Ok(Enrollment {
            factor_id: text(&v["id"])?,
            uri: text(&v["totp"]["uri"])?,
            secret: text(&v["totp"]["secret"])?,
        })
    }

    /// The person's verified TOTP factor, if they have one.
    pub fn verified_totp(&self, access_token: &str) -> Result<Option<String>, AuthError> {
        let v = self.get("/user", access_token)?;
        Ok(v["factors"].as_array().and_then(|fs| {
            fs.iter()
                .find(|f| f["factor_type"] == "totp" && f["status"] == "verified")
                .and_then(|f| f["id"].as_str().map(str::to_string))
        }))
    }

    /// Answer a TOTP code. The returned session carries `aal2`.
    pub fn verify_totp(
        &self,
        access_token: &str,
        factor_id: &str,
        code: &str,
    ) -> Result<Session, AuthError> {
        let code = code.trim();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AuthError::Refused("the code is six digits".into()));
        }
        if factor_id.is_empty()
            || !factor_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(AuthError::Unexpected);
        }
        let challenge = self.post(
            &format!("/factors/{factor_id}/challenge"),
            Some(access_token),
            &json!({}),
        )?;
        let body = json!({ "challenge_id": text(&challenge["id"])?, "code": code });
        self.session(self.post(
            &format!("/factors/{factor_id}/verify"),
            Some(access_token),
            &body,
        )?)
    }

    fn session(&self, v: Value) -> Result<Session, AuthError> {
        serde_json::from_value(v).map_err(|_| AuthError::Unexpected)
    }

    fn post(&self, path: &str, bearer: Option<&str>, body: &Value) -> Result<Value, AuthError> {
        self.post_at(&format!("{}{path}", self.base), bearer, body)
    }

    fn get(&self, path: &str, bearer: &str) -> Result<Value, AuthError> {
        self.get_at(&format!("{}{path}", self.base), bearer)
    }

    pub(crate) fn post_at(
        &self,
        url: &str,
        bearer: Option<&str>,
        body: &Value,
    ) -> Result<Value, AuthError> {
        let mut req = self.agent.post(url).header("apikey", &self.anon_key);
        if let Some(t) = bearer {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        read(req.send_json(body))
    }

    pub(crate) fn get_at(&self, url: &str, bearer: &str) -> Result<Value, AuthError> {
        read(
            self.agent
                .get(url)
                .header("apikey", &self.anon_key)
                .header("authorization", format!("Bearer {bearer}"))
                .call(),
        )
    }

    /// End this session on the server (its refresh token stops working). Best effort: the caller
    /// forgets its copy either way.
    pub fn sign_out(&self, access_token: &str) {
        let _ = self
            .agent
            .post(format!("{}/logout?scope=local", self.base))
            .header("apikey", &self.anon_key)
            .header("authorization", format!("Bearer {access_token}"))
            .send_empty();
    }
}

fn read(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, AuthError> {
    let mut resp = r.map_err(|e| AuthError::Network(clean(&e.to_string())))?;
    let status = resp.status().as_u16();
    let v: Value = resp
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .map_err(|_| AuthError::Unexpected)?;
    if (200..300).contains(&status) {
        return Ok(v);
    }
    // GoTrue explains itself in one of these fields; never echo the whole body.
    let why = ["msg", "error_description", "message", "error"]
        .iter()
        .find_map(|k| v[*k].as_str())
        .unwrap_or("request failed");
    Err(AuthError::Refused(clean(why)))
}

fn text(v: &Value) -> Result<String, AuthError> {
    v.as_str().map(str::to_string).ok_or(AuthError::Unexpected)
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(160).collect()
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
