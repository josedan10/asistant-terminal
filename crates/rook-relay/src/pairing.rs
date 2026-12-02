//! Pairing a new computer: it presents a one-time code (made by a signed-in user, shown as a QR
//! code) and gets back a device token, once. The relay only ever handles the sha256 of the code
//! and of the token; the code is spent by the same call that creates the device.
//!
//! Attempts are rate limited per client address: a code carries 244 random bits so guessing is
//! hopeless, but nothing should be able to hammer the database through this door.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::auth::{BoxFut, Device, MemoryDevices, StoreError, token_hash};

/// Where pairings are redeemed (Postgres in production, memory for development and tests).
pub trait PairingStore: Send + Sync {
    /// Spend the pairing whose code hashes to `code_hash` and create the device with
    /// `token_hash`. `Ok(None)` when the code is unknown, used or expired (not told apart).
    fn redeem<'a>(
        &'a self,
        code_hash: &'a str,
        token_hash: &'a str,
    ) -> BoxFut<'a, Result<Option<String>, StoreError>>;
}

/// A fresh device token: `rkd_` and 64 hex digits (256 bits from the operating system).
pub fn new_token() -> Result<String, StoreError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| StoreError("no secure random source".into()))?;
    Ok(format!(
        "rkd_{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

/// A token bucket per client address: `burst` attempts, one more every `refill`.
pub struct PairLimiter {
    burst: f64,
    refill: Duration,
    seen: HashMap<IpAddr, (f64, Instant)>,
}

impl PairLimiter {
    pub fn new(burst: u32, refill: Duration) -> Self {
        Self {
            burst: f64::from(burst),
            refill,
            seen: HashMap::new(),
        }
    }

    pub fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        // Keep the table small: forget addresses whose allowance has fully recovered.
        if self.seen.len() > 10_000 {
            let (burst, refill) = (self.burst, self.refill);
            self.seen.retain(|_, (tokens, at)| {
                *tokens + now.saturating_duration_since(*at).as_secs_f64() / refill.as_secs_f64()
                    < burst
            });
        }
        let entry = self.seen.entry(ip).or_insert((self.burst, now));
        let earned =
            now.saturating_duration_since(entry.1).as_secs_f64() / self.refill.as_secs_f64();
        entry.0 = (entry.0 + earned).min(self.burst);
        entry.1 = now;
        if entry.0 >= 1.0 - 1e-9 {
            entry.0 -= 1.0;
            true
        } else {
            false
        }
    }
}

struct Waiting {
    user_id: String,
    name: String,
    expires: Instant,
    used: bool,
}

/// Pairings in memory, creating devices in a [`MemoryDevices`] (development and tests).
pub struct MemoryPairing {
    devices: Arc<MemoryDevices>,
    codes: Mutex<HashMap<String, Waiting>>,
    next: Mutex<u64>,
}

impl MemoryPairing {
    pub fn new(devices: Arc<MemoryDevices>) -> Self {
        Self {
            devices,
            codes: Mutex::default(),
            next: Mutex::new(0),
        }
    }

    /// Make a pairing waiting for `code` to be presented.
    pub fn add_code(&self, code: &str, user_id: &str, name: &str, valid_for: Duration) {
        self.codes.lock().unwrap_or_else(|e| e.into_inner()).insert(
            token_hash(code),
            Waiting {
                user_id: user_id.into(),
                name: name.into(),
                expires: Instant::now() + valid_for,
                used: false,
            },
        );
    }
}

impl PairingStore for MemoryPairing {
    fn redeem<'a>(
        &'a self,
        code_hash: &'a str,
        token_hash: &'a str,
    ) -> BoxFut<'a, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
            let Some(w) = codes.get_mut(code_hash) else {
                return Ok(None);
            };
            if w.used || w.expires <= Instant::now() {
                return Ok(None);
            }
            w.used = true;
            let id = {
                let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
                *n += 1;
                format!("dev-{n}")
            };
            self.devices.add_hashed(
                token_hash.to_string(),
                Device {
                    id: id.clone(),
                    user_id: w.user_id.clone(),
                    name: w.name.clone(),
                },
            );
            Ok(Some(id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::DeviceStore;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, last])
    }

    #[test]
    fn tokens_are_rkd_plus_64_hex_and_never_repeat() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        for t in [&a, &b] {
            assert!(t.starts_with("rkd_") && t.len() == 68, "{t}");
            assert!(t[4..].bytes().all(|c| c.is_ascii_hexdigit()));
        }
        assert_ne!(a, b);
    }

    #[test]
    fn the_limiter_allows_a_few_attempts_then_one_per_interval_per_address() {
        let mut l = PairLimiter::new(3, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(l.allow(ip(1), t0) && l.allow(ip(1), t0) && l.allow(ip(1), t0));
        assert!(!l.allow(ip(1), t0), "the fourth in the same instant");
        assert!(l.allow(ip(2), t0), "another address has its own allowance");
        assert!(
            !l.allow(ip(1), t0 + Duration::from_secs(30)),
            "half an interval is not enough"
        );
        assert!(
            l.allow(ip(1), t0 + Duration::from_secs(60)),
            "one more after a full interval"
        );
        assert!(!l.allow(ip(1), t0 + Duration::from_secs(61)));
    }

    #[tokio::test]
    async fn a_memory_pairing_is_single_use_expires_and_creates_the_device() {
        let devices = Arc::new(MemoryDevices::default());
        let p = MemoryPairing::new(devices.clone());
        p.add_code("rkp_one", "user-1", "Work Mac", Duration::from_secs(300));
        p.add_code("rkp_late", "user-1", "Late", Duration::ZERO);
        let id = p
            .redeem(&token_hash("rkp_one"), &token_hash("rkd_tok"))
            .await
            .unwrap()
            .unwrap();
        let found = devices.find(&token_hash("rkd_tok")).await.unwrap().unwrap();
        assert_eq!(
            (found.id, found.user_id, found.name),
            (id, "user-1".into(), "Work Mac".into())
        );
        assert!(
            p.redeem(&token_hash("rkp_one"), &token_hash("rkd_t2"))
                .await
                .unwrap()
                .is_none(),
            "once"
        );
        assert!(
            p.redeem(&token_hash("rkp_late"), &token_hash("rkd_t3"))
                .await
                .unwrap()
                .is_none(),
            "expired"
        );
        assert!(
            p.redeem(&token_hash("rkp_nope"), &token_hash("rkd_t4"))
                .await
                .unwrap()
                .is_none(),
            "unknown"
        );
        assert!(
            devices.find(&token_hash("rkd_t2")).await.unwrap().is_none(),
            "no device from a failed redeem"
        );
    }
}
