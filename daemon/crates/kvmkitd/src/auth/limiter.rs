use std::{
    collections::VecDeque,
    net::IpAddr,
    time::{Duration, Instant},
};

use super::AuthError;

const MAX_PEERS: usize = 1024;
const BURST: u64 = 5;

struct Peer {
    ip: IpAddr,
    refill: Instant,
    remaining: u64,
    failures: u32,
    blocked_until: Instant,
}

#[derive(Default)]
pub(super) struct Limiter(VecDeque<Peer>);

impl Limiter {
    // One credit per second. Keep the most recently attempted address at the back.
    pub fn admit(&mut self, ip: IpAddr, now: Instant) -> Result<(), AuthError> {
        let mut peer = match self.0.iter().position(|p| p.ip == ip) {
            Some(i) => self.0.remove(i).unwrap(),
            None => {
                if self.0.len() == MAX_PEERS {
                    self.0.pop_front();
                }
                Peer {
                    ip,
                    refill: now,
                    remaining: BURST,
                    failures: 0,
                    blocked_until: now,
                }
            }
        };
        let elapsed = now.saturating_duration_since(peer.refill).as_secs();
        peer.refill += Duration::from_secs(elapsed);
        peer.remaining = BURST.min(peer.remaining.saturating_add(elapsed));
        let allowed = now >= peer.blocked_until && peer.remaining > 0;
        if allowed {
            peer.remaining -= 1;
        }
        self.0.push_back(peer);
        allowed.then_some(()).ok_or(AuthError::RateLimited)
    }

    pub fn record(&mut self, ip: IpAddr, now: Instant, success: bool) {
        if let Some(peer) = self.0.iter_mut().find(|p| p.ip == ip) {
            if success {
                peer.failures = 0;
            } else {
                peer.blocked_until = now + Duration::from_secs(1 << peer.failures);
                peer.failures = 6.min(peer.failures + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn bounded_lru_burst_refill_and_backoff() {
        let mut limiter = Limiter::default();
        let start = Instant::now();
        let ip = |n: u32| IpAddr::V4(Ipv4Addr::from(n));
        for i in 0..1024 {
            limiter.admit(ip(i), start).unwrap();
        }
        for _ in 1..BURST {
            limiter.admit(ip(0), start).unwrap();
        }
        assert!(limiter.admit(ip(0), start).is_err());
        limiter.admit(ip(1024), start).unwrap();
        assert_eq!(limiter.0.len(), MAX_PEERS);
        assert_eq!(limiter.0.front().unwrap().ip, ip(2));
        let mut now = start + Duration::from_secs(1);
        for seconds in [1, 2, 4, 8, 16, 32, 64, 64] {
            limiter.admit(ip(0), now).unwrap();
            limiter.record(ip(0), now, false);
            now += Duration::from_secs(seconds);
            assert!(
                limiter
                    .admit(ip(0), now - Duration::from_millis(1))
                    .is_err()
            );
        }
        limiter.admit(ip(0), now).unwrap();
        limiter.record(ip(0), now, true);
        limiter.record(ip(0), now, false);
        limiter.admit(ip(0), now + Duration::from_secs(1)).unwrap();
    }
}
