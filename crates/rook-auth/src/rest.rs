//! The few data calls a signed-in person makes about their computers (Supabase's REST API; row
//! level security limits every call to their own rows): list, pair a new one, revoke one.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::gotrue::{AuthError, Client};

/// One of the person's computers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default, alias = "created_at")]
    pub created_at: Option<String>,
    #[serde(default, alias = "last_seen")]
    pub last_seen: Option<String>,
    #[serde(default, alias = "revoked_at")]
    pub revoked_at: Option<String>,
}

/// A one-time code for a new computer. It is a secret until used or expired.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    pub code: String,
    pub expires_at: String,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("code", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

const SELECT: &str = "select=id,name,created_at,last_seen,revoked_at&order=created_at.desc";

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

impl Client {
    /// The person's computers, newest first (revoked ones included, marked).
    pub fn devices(&self, access_token: &str) -> Result<Vec<Device>, AuthError> {
        let v = self.get_at(
            &format!("{}/rest/v1/devices?{SELECT}", self.root),
            access_token,
        )?;
        serde_json::from_value(v).map_err(|_| AuthError::Unexpected)
    }

    /// Start pairing a new computer called `name` (1 to 64 characters).
    pub fn create_pairing(&self, access_token: &str, name: &str) -> Result<Pairing, AuthError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(AuthError::Refused(
                "a computer name of 1 to 64 characters".into(),
            ));
        }
        let v = self.post_at(
            &format!("{}/rest/v1/rpc/create_pairing", self.root),
            Some(access_token),
            &json!({ "p_device_name": name }),
        )?;
        // A function that returns a table answers with a list of rows.
        let row = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
        let text = |k: &str| row[k].as_str().map(str::to_string);
        match (text("code"), text("expires_at")) {
            (Some(code), Some(expires_at)) => Ok(Pairing { code, expires_at }),
            _ => Err(AuthError::Unexpected),
        }
    }

    /// Revoke one of the person's computers. `Ok(false)` means it was not theirs or does not exist.
    pub fn revoke_device(&self, access_token: &str, device_id: &str) -> Result<bool, AuthError> {
        if !is_uuid(device_id) {
            return Err(AuthError::Refused("that is not a computer id".into()));
        }
        let v: Value = self.post_at(
            &format!("{}/rest/v1/rpc/revoke_device", self.root),
            Some(access_token),
            &json!({ "p_device_id": device_id }),
        )?;
        v.as_bool().ok_or(AuthError::Unexpected)
    }
}
