//! ES256 JSON Web Token verification, deliberately narrow.
//!
//! Only `ES256` is accepted. The algorithm comes from the verifier, never from the token: a
//! token that says `none`, `HS256` or anything else is refused before any key is touched, which
//! closes the classic algorithm-confusion attacks. Keys are P-256 public keys from a JWKS (what
//! Supabase publishes) or added directly (tests).

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::Deserialize;

/// Longest token accepted, in bytes.
pub const MAX_TOKEN_BYTES: usize = 4096;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum JwtError {
    #[error("malformed token")]
    Malformed,
    #[error("algorithm not allowed")]
    Algorithm,
    #[error("unknown signing key")]
    UnknownKey,
    #[error("bad signature")]
    Signature,
    #[error("token expired")]
    Expired,
    #[error("token not valid yet")]
    NotYetValid,
    #[error("wrong audience")]
    Audience,
    #[error("wrong issuer")]
    Issuer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub sub: String,
    /// Supabase's authenticator assurance level: `aal2` means the user passed MFA.
    pub aal: Option<String>,
    pub exp: u64,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Aud {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct RawClaims {
    sub: String,
    exp: u64,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(default)]
    aud: Option<Aud>,
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aal: Option<String>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default)]
    crv: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    x: String,
    #[serde(default)]
    y: String,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

pub struct JwtVerifier {
    /// By key id; `""` holds a key added without one.
    keys: BTreeMap<String, VerifyingKey>,
    audience: String,
    issuer: Option<String>,
    /// Allowed clock difference in seconds.
    skew: u64,
}

impl JwtVerifier {
    pub fn new(audience: impl Into<String>, issuer: Option<String>) -> Self {
        Self {
            keys: BTreeMap::new(),
            audience: audience.into(),
            issuer,
            skew: 30,
        }
    }

    pub fn add_key(&mut self, kid: impl Into<String>, key: VerifyingKey) {
        self.keys.insert(kid.into(), key);
    }

    /// Replace the keys with the P-256 ones in a JWKS document; other key types are ignored.
    /// Fails (leaving the old keys) when none is usable, so a bad fetch can't lock everyone out.
    pub fn set_jwks(&mut self, json: &str) -> Result<usize, JwtError> {
        let jwks: Jwks = serde_json::from_str(json).map_err(|_| JwtError::Malformed)?;
        let mut keys = BTreeMap::new();
        for k in jwks.keys {
            if k.kty != "EC" || k.crv != "P-256" {
                continue;
            }
            let (Ok(x), Ok(y)) = (URL_SAFE_NO_PAD.decode(&k.x), URL_SAFE_NO_PAD.decode(&k.y))
            else {
                continue;
            };
            if x.len() != 32 || y.len() != 32 {
                continue;
            }
            let mut point = vec![0x04];
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            if let Ok(key) = VerifyingKey::from_sec1_bytes(&point) {
                keys.insert(k.kid.unwrap_or_default(), key);
            }
        }
        if keys.is_empty() {
            return Err(JwtError::UnknownKey);
        }
        let n = keys.len();
        self.keys = keys;
        Ok(n)
    }

    /// Verify `token` at unix time `now` (seconds) and return its claims.
    pub fn verify(&self, token: &str, now: u64) -> Result<Claims, JwtError> {
        if token.len() > MAX_TOKEN_BYTES {
            return Err(JwtError::Malformed);
        }
        let mut parts = token.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(JwtError::Malformed);
        };
        let decode = |part: &str| {
            URL_SAFE_NO_PAD
                .decode(part)
                .map_err(|_| JwtError::Malformed)
        };
        let header: Header =
            serde_json::from_slice(&decode(h)?).map_err(|_| JwtError::Malformed)?;
        if header.alg != "ES256" {
            return Err(JwtError::Algorithm);
        }
        let key = match header.kid.as_deref() {
            Some(kid) => self.keys.get(kid),
            None if self.keys.len() == 1 => self.keys.values().next(),
            None => None,
        }
        .ok_or(JwtError::UnknownKey)?;
        let signature = Signature::from_slice(&decode(s)?).map_err(|_| JwtError::Malformed)?;
        key.verify(format!("{h}.{p}").as_bytes(), &signature)
            .map_err(|_| JwtError::Signature)?;

        let c: RawClaims = serde_json::from_slice(&decode(p)?).map_err(|_| JwtError::Malformed)?;
        if now > c.exp.saturating_add(self.skew) {
            return Err(JwtError::Expired);
        }
        if c.nbf.is_some_and(|nbf| nbf > now.saturating_add(self.skew)) {
            return Err(JwtError::NotYetValid);
        }
        let aud_ok = match &c.aud {
            Some(Aud::One(a)) => *a == self.audience,
            Some(Aud::Many(v)) => v.contains(&self.audience),
            None => false,
        };
        if !aud_ok {
            return Err(JwtError::Audience);
        }
        if let Some(want) = &self.issuer
            && c.iss.as_deref() != Some(want.as_str())
        {
            return Err(JwtError::Issuer);
        }
        if c.sub.is_empty() || c.sub.len() > 128 {
            return Err(JwtError::Malformed);
        }
        Ok(Claims {
            sub: c.sub,
            aal: c.aal,
            exp: c.exp,
        })
    }
}

/// Test helpers: sign tokens with a fixed key.
#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use super::*;
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Signer;

    /// A fixed, public test key. It signs nothing real.
    pub fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_slice(&[seed.max(1); 32]).expect("valid scalar")
    }

    pub fn verifier(seed: u8, kid: &str) -> JwtVerifier {
        let mut v = JwtVerifier::new("authenticated", None);
        v.add_key(kid, *signing_key(seed).verifying_key());
        v
    }

    /// Sign `payload` (JSON) with header `{"alg": alg, "kid": kid}`.
    pub fn sign(seed: u8, alg: &str, kid: Option<&str>, payload: &str) -> String {
        let header = match kid {
            Some(k) => format!(r#"{{"alg":"{alg}","kid":"{k}"}}"#),
            None => format!(r#"{{"alg":"{alg}"}}"#),
        };
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(payload)
        );
        let sig: Signature = signing_key(seed).sign(signing_input.as_bytes());
        format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
    }

    pub fn claims(sub: &str, exp: u64, extra: &str) -> String {
        format!(r#"{{"sub":"{sub}","exp":{exp},"aud":"authenticated"{extra}}}"#)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn ok(extra: &str) -> String {
        sign(1, "ES256", Some("k1"), &claims("user-1", NOW + 600, extra))
    }

    #[test]
    fn accepts_a_valid_token() {
        let v = verifier(1, "k1");
        let c = v.verify(&ok(r#","aal":"aal2""#), NOW).unwrap();
        assert_eq!(c.sub, "user-1");
        assert_eq!(c.aal.as_deref(), Some("aal2"));
    }

    #[test]
    fn refuses_other_algorithms_before_looking_at_keys() {
        let v = verifier(1, "k1");
        for alg in ["none", "HS256", "RS256", "es256", "ES384"] {
            let t = sign(1, alg, Some("k1"), &claims("u", NOW + 60, ""));
            assert_eq!(v.verify(&t, NOW), Err(JwtError::Algorithm), "{alg}");
        }
        // An unsigned token with an empty signature part.
        let unsigned = format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#),
            URL_SAFE_NO_PAD.encode(claims("u", NOW + 60, ""))
        );
        assert!(v.verify(&unsigned, NOW).is_err());
    }

    #[test]
    fn refuses_a_token_signed_by_another_key_or_tampered_with() {
        let v = verifier(1, "k1");
        let other = sign(2, "ES256", Some("k1"), &claims("u", NOW + 60, ""));
        assert_eq!(v.verify(&other, NOW), Err(JwtError::Signature));
        let t = ok("");
        let mut parts: Vec<&str> = t.split('.').collect();
        let forged = URL_SAFE_NO_PAD.encode(claims("someone-else", NOW + 600, ""));
        parts[1] = &forged;
        assert_eq!(v.verify(&parts.join("."), NOW), Err(JwtError::Signature));
    }

    #[test]
    fn checks_expiry_and_not_before_with_a_small_skew() {
        let v = verifier(1, "k1");
        let t = sign(1, "ES256", Some("k1"), &claims("u", NOW, r#","nbf":0"#));
        assert!(v.verify(&t, NOW + 30).is_ok(), "within skew");
        assert_eq!(v.verify(&t, NOW + 31), Err(JwtError::Expired));
        let later = sign(
            1,
            "ES256",
            Some("k1"),
            &claims("u", NOW + 999, &format!(r#","nbf":{}"#, NOW + 100)),
        );
        assert_eq!(v.verify(&later, NOW), Err(JwtError::NotYetValid));
        assert!(v.verify(&later, NOW + 70).is_ok());
    }

    #[test]
    fn checks_audience_and_issuer() {
        let mut v = verifier(1, "k1");
        let wrong = sign(
            1,
            "ES256",
            Some("k1"),
            r#"{"sub":"u","exp":1900000000,"aud":"other"}"#,
        );
        assert_eq!(v.verify(&wrong, NOW), Err(JwtError::Audience));
        let missing = sign(1, "ES256", Some("k1"), r#"{"sub":"u","exp":1900000000}"#);
        assert_eq!(v.verify(&missing, NOW), Err(JwtError::Audience));
        let many = sign(
            1,
            "ES256",
            Some("k1"),
            r#"{"sub":"u","exp":1900000000,"aud":["x","authenticated"]}"#,
        );
        assert!(v.verify(&many, NOW).is_ok());
        v.issuer = Some("https://proj.supabase.co/auth/v1".into());
        assert_eq!(v.verify(&ok(""), NOW), Err(JwtError::Issuer));
        let right = sign(
            1,
            "ES256",
            Some("k1"),
            &claims(
                "u",
                NOW + 60,
                r#","iss":"https://proj.supabase.co/auth/v1""#,
            ),
        );
        assert!(v.verify(&right, NOW).is_ok());
    }

    #[test]
    fn key_selection_by_kid() {
        let v = verifier(1, "k1");
        let unknown = sign(1, "ES256", Some("zzz"), &claims("u", NOW + 60, ""));
        assert_eq!(v.verify(&unknown, NOW), Err(JwtError::UnknownKey));
        // No kid is fine when there is exactly one key, ambiguous otherwise.
        let nokid = sign(1, "ES256", None, &claims("u", NOW + 60, ""));
        assert!(v.verify(&nokid, NOW).is_ok());
        let mut two = verifier(1, "k1");
        two.add_key("k2", *signing_key(3).verifying_key());
        assert_eq!(two.verify(&nokid, NOW), Err(JwtError::UnknownKey));
    }

    #[test]
    fn malformed_tokens_are_refused() {
        let v = verifier(1, "k1");
        for bad in [
            "",
            "a",
            "a.b",
            "a.b.c.d",
            "!!.@@.##",
            &"x".repeat(MAX_TOKEN_BYTES + 1),
        ] {
            assert!(v.verify(bad, NOW).is_err(), "{bad:.20}");
        }
    }

    #[test]
    fn jwks_replaces_keys_and_a_bad_document_keeps_the_old_ones() {
        let key = signing_key(1);
        let point = key.verifying_key().to_sec1_point(false);
        let jwks = format!(
            r#"{{"keys":[{{"kty":"RSA","kid":"r"}},{{"kty":"EC","crv":"P-256","kid":"k9","x":"{}","y":"{}"}}]}}"#,
            URL_SAFE_NO_PAD.encode(point.x().unwrap()),
            URL_SAFE_NO_PAD.encode(point.y().unwrap()),
        );
        let mut v = JwtVerifier::new("authenticated", None);
        assert_eq!(v.set_jwks(&jwks), Ok(1));
        let t = sign(1, "ES256", Some("k9"), &claims("u", NOW + 60, ""));
        assert!(v.verify(&t, NOW).is_ok());
        assert!(v.set_jwks(r#"{"keys":[]}"#).is_err());
        assert!(v.set_jwks("garbage").is_err());
        assert!(v.verify(&t, NOW).is_ok(), "old keys kept");
    }
}
