//! Quotas and rate limits for API keys. Pure logic: no I/O, the caller passes
//! the current time, so every rule is unit tested.
//!
//! * Quotas (daily / monthly / total tokens) count input + output tokens and
//!   are kept in the database, so they survive restarts.
//! * RPM, TPM and the number of concurrent requests are kept in memory over a
//!   sliding 60 second window. They start empty when the API server starts.
//!
//! A limit of `None` means unlimited, which is the default for every field.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Input + output tokens per calendar day (local time).
    pub daily_tokens: Option<u64>,
    /// Input + output tokens per calendar month (local time).
    pub monthly_tokens: Option<u64>,
    /// Input + output tokens since the key was created or its usage was reset.
    pub total_tokens: Option<u64>,
    /// Requests per minute.
    pub rpm: Option<u32>,
    /// Tokens (input + output) per minute.
    pub tpm: Option<u64>,
    /// Requests running at the same time.
    pub max_concurrent: Option<u32>,
}

impl Limits {
    /// Zero is not a useful limit; it is treated as "unlimited" so a cleared
    /// field in the UI never locks a key out by accident.
    pub fn normalized(mut self) -> Self {
        fn nz<T: PartialEq + Default>(v: Option<T>) -> Option<T> {
            v.filter(|x| *x != T::default())
        }
        self.daily_tokens = nz(self.daily_tokens);
        self.monthly_tokens = nz(self.monthly_tokens);
        self.total_tokens = nz(self.total_tokens);
        self.rpm = nz(self.rpm);
        self.tpm = nz(self.tpm);
        self.max_concurrent = nz(self.max_concurrent);
        self
    }
}

/// Token counters the quotas are checked against.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuotaUsage {
    /// `YYYY-MM-DD` the day counter belongs to.
    pub day: String,
    pub day_tokens: u64,
    /// `YYYY-MM` the month counter belongs to.
    pub month: String,
    pub month_tokens: u64,
    pub total_tokens: u64,
}

impl QuotaUsage {
    /// The counters as they are on `day` / `month`: a period that has ended counts as zero.
    pub fn rolled(&self, day: &str, month: &str) -> QuotaUsage {
        let mut u = self.clone();
        if u.day != day {
            u.day = day.to_string();
            u.day_tokens = 0;
        }
        if u.month != month {
            u.month = month.to_string();
            u.month_tokens = 0;
        }
        u
    }

    pub fn add(&mut self, day: &str, month: &str, tokens: u64) {
        *self = self.rolled(day, month);
        self.day_tokens = self.day_tokens.saturating_add(tokens);
        self.month_tokens = self.month_tokens.saturating_add(tokens);
        self.total_tokens = self.total_tokens.saturating_add(tokens);
    }
}

/// An error in the OpenAI format: `{"error":{"message","type","param","code"}}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub kind: &'static str,
    pub code: &'static str,
    pub message: String,
    /// Seconds, sent as `Retry-After` on 429 responses.
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: u16, kind: &'static str, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, kind, code, message: message.into(), retry_after: None }
    }

    pub fn body(&self) -> serde_json::Value {
        serde_json::json!({
            "error": { "message": self.message, "type": self.kind, "param": null, "code": self.code }
        })
    }
}

/// Why a request was refused before it reached the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    Quota { period: &'static str, limit: u64, used: u64 },
    Rpm { limit: u32, retry_after: u64 },
    Tpm { limit: u64, used: u64, retry_after: u64 },
    Concurrency { limit: u32 },
}

impl Denial {
    pub fn to_error(&self) -> ApiError {
        match *self {
            Denial::Quota { period, limit, used } => ApiError::new(
                429,
                "insufficient_quota",
                "insufficient_quota",
                format!("You exceeded the {period} token quota of this API key: limit {limit}, used {used}."),
            ),
            Denial::Rpm { limit, retry_after } => ApiError {
                retry_after: Some(retry_after),
                ..ApiError::new(429, "requests", "rate_limit_exceeded", format!("Rate limit reached for requests per min (RPM): limit {limit}. Please try again in {retry_after}s."))
            },
            Denial::Tpm { limit, used, retry_after } => ApiError {
                retry_after: Some(retry_after),
                ..ApiError::new(429, "tokens", "rate_limit_exceeded", format!("Rate limit reached for tokens per min (TPM): limit {limit}, used {used}. Please try again in {retry_after}s."))
            },
            Denial::Concurrency { limit } => ApiError {
                retry_after: Some(1),
                ..ApiError::new(429, "requests", "rate_limit_exceeded", format!("Too many concurrent requests for this API key: limit {limit}."))
            },
        }
    }
}

/// Checks the token quotas. `usage` must already be rolled to today.
pub fn check_quota(limits: &Limits, usage: &QuotaUsage) -> Option<Denial> {
    let checks = [
        ("daily", limits.daily_tokens, usage.day_tokens),
        ("monthly", limits.monthly_tokens, usage.month_tokens),
        ("total", limits.total_tokens, usage.total_tokens),
    ];
    checks.into_iter().find_map(|(period, limit, used)| match limit {
        Some(l) if used >= l => Some(Denial::Quota { period, limit: l, used }),
        _ => None,
    })
}

/// Per-key sliding window: request times, token counts and requests in flight.
#[derive(Debug, Default)]
pub struct Window {
    requests: VecDeque<Instant>,
    tokens: VecDeque<(Instant, u64)>,
    pub inflight: u32,
}

fn secs_left(oldest: Instant, now: Instant) -> u64 {
    let left = WINDOW.saturating_sub(now.saturating_duration_since(oldest));
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

impl Window {
    fn prune(&mut self, now: Instant) {
        while self.requests.front().is_some_and(|t| now.saturating_duration_since(*t) >= WINDOW) {
            self.requests.pop_front();
        }
        while self.tokens.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) >= WINDOW) {
            self.tokens.pop_front();
        }
    }

    /// Tokens counted in the last 60 seconds.
    pub fn tokens_in_window(&mut self, now: Instant) -> u64 {
        self.prune(now);
        self.tokens.iter().map(|(_, n)| n).sum()
    }

    pub fn requests_in_window(&mut self, now: Instant) -> u32 {
        self.prune(now);
        self.requests.len() as u32
    }

    /// Admits a request or says why not. On success the request is counted
    /// for RPM and as in flight until [`Window::finish`].
    pub fn try_admit(&mut self, limits: &Limits, now: Instant) -> Result<(), Denial> {
        self.prune(now);
        if let Some(limit) = limits.max_concurrent {
            if self.inflight >= limit {
                return Err(Denial::Concurrency { limit });
            }
        }
        if let Some(limit) = limits.rpm {
            if self.requests.len() as u32 >= limit {
                let retry_after = self.requests.front().map(|t| secs_left(*t, now)).unwrap_or(1).max(1);
                return Err(Denial::Rpm { limit, retry_after });
            }
        }
        if let Some(limit) = limits.tpm {
            let used: u64 = self.tokens.iter().map(|(_, n)| n).sum();
            if used >= limit {
                // Wait until enough of the oldest entries have left the window.
                let mut left = used;
                let mut retry_after = 1;
                for (t, n) in &self.tokens {
                    left -= n;
                    if left < limit {
                        retry_after = secs_left(*t, now).max(1);
                        break;
                    }
                }
                return Err(Denial::Tpm { limit, used, retry_after });
            }
        }
        self.requests.push_back(now);
        self.inflight += 1;
        Ok(())
    }

    /// Ends a request admitted by [`Window::try_admit`] and counts its tokens for TPM.
    pub fn finish(&mut self, now: Instant, tokens: u64) {
        self.inflight = self.inflight.saturating_sub(1);
        if tokens > 0 {
            self.tokens.push_back((now, tokens));
        }
        self.prune(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim() -> Limits {
        Limits::default()
    }

    #[test]
    fn unlimited_by_default() {
        let mut w = Window::default();
        let now = Instant::now();
        for _ in 0..1000 {
            assert!(w.try_admit(&lim(), now).is_ok());
        }
        assert_eq!(w.inflight, 1000);
        let u = QuotaUsage { day_tokens: u64::MAX / 2, month_tokens: u64::MAX / 2, total_tokens: u64::MAX / 2, ..Default::default() };
        assert_eq!(check_quota(&lim(), &u), None);
    }

    #[test]
    fn zero_limits_mean_unlimited() {
        let l = Limits { rpm: Some(0), tpm: Some(0), max_concurrent: Some(0), daily_tokens: Some(0), ..lim() }.normalized();
        assert_eq!(l, Limits::default());
    }

    #[test]
    fn rpm_slides_over_sixty_seconds() {
        let l = Limits { rpm: Some(2), ..lim() };
        let mut w = Window::default();
        let t0 = Instant::now();
        assert!(w.try_admit(&l, t0).is_ok());
        w.finish(t0, 0);
        assert!(w.try_admit(&l, t0 + Duration::from_secs(10)).is_ok());
        w.finish(t0, 0);
        match w.try_admit(&l, t0 + Duration::from_secs(20)) {
            Err(Denial::Rpm { limit: 2, retry_after }) => assert_eq!(retry_after, 40),
            other => panic!("{other:?}"),
        }
        // The first request leaves the window at t0 + 60 s.
        assert!(w.try_admit(&l, t0 + Duration::from_secs(60)).is_ok());
        assert!(w.try_admit(&l, t0 + Duration::from_secs(61)).is_err());
    }

    #[test]
    fn tpm_counts_finished_tokens() {
        let l = Limits { tpm: Some(100), ..lim() };
        let mut w = Window::default();
        let t0 = Instant::now();
        w.try_admit(&l, t0).unwrap();
        w.finish(t0, 60);
        w.try_admit(&l, t0 + Duration::from_secs(5)).unwrap();
        w.finish(t0 + Duration::from_secs(5), 50);
        assert_eq!(w.tokens_in_window(t0 + Duration::from_secs(6)), 110);
        match w.try_admit(&l, t0 + Duration::from_secs(6)) {
            // Dropping the first 60 tokens (at t0) brings it under 100: 54 s left.
            Err(Denial::Tpm { limit: 100, used: 110, retry_after }) => assert_eq!(retry_after, 54),
            other => panic!("{other:?}"),
        }
        assert!(w.try_admit(&l, t0 + Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn concurrency_released_on_finish() {
        let l = Limits { max_concurrent: Some(2), ..lim() };
        let mut w = Window::default();
        let t = Instant::now();
        w.try_admit(&l, t).unwrap();
        w.try_admit(&l, t).unwrap();
        assert_eq!(w.try_admit(&l, t), Err(Denial::Concurrency { limit: 2 }));
        w.finish(t, 10);
        assert!(w.try_admit(&l, t).is_ok());
        // Finishing more often than admitted never underflows.
        for _ in 0..5 {
            w.finish(t, 0);
        }
        assert_eq!(w.inflight, 0);
    }

    #[test]
    fn quota_periods_roll_over() {
        let mut u = QuotaUsage::default();
        u.add("2026-12-05", "2026-12", 70);
        u.add("2026-12-05", "2026-12", 30);
        assert_eq!((u.day_tokens, u.month_tokens, u.total_tokens), (100, 100, 100));
        let l = Limits { daily_tokens: Some(100), monthly_tokens: Some(150), total_tokens: Some(1000), ..lim() };
        assert_eq!(check_quota(&l, &u.rolled("2026-12-05", "2026-12")), Some(Denial::Quota { period: "daily", limit: 100, used: 100 }));
        // Next day: the daily counter is back to zero, the month keeps counting.
        let next = u.rolled("2026-12-06", "2026-12");
        assert_eq!(check_quota(&l, &next), None);
        u.add("2026-12-06", "2026-12", 60);
        assert_eq!(u.day_tokens, 60);
        assert_eq!(check_quota(&l, &u.rolled("2026-12-06", "2026-12")), Some(Denial::Quota { period: "monthly", limit: 150, used: 160 }));
        // Next month: only the total remains.
        let jan = u.rolled("2027-01-01", "2027-01");
        assert_eq!((jan.day_tokens, jan.month_tokens, jan.total_tokens), (0, 0, 160));
        let l2 = Limits { total_tokens: Some(160), ..lim() };
        assert_eq!(check_quota(&l2, &jan), Some(Denial::Quota { period: "total", limit: 160, used: 160 }));
    }

    #[test]
    fn errors_are_openai_shaped() {
        let e = Denial::Quota { period: "daily", limit: 1, used: 2 }.to_error();
        assert_eq!(e.status, 429);
        let b = e.body();
        assert_eq!(b["error"]["type"], "insufficient_quota");
        assert_eq!(b["error"]["code"], "insufficient_quota");
        assert!(b["error"]["message"].as_str().unwrap().contains("daily"));
        let r = Denial::Rpm { limit: 1, retry_after: 7 }.to_error();
        assert_eq!((r.status, r.code, r.retry_after), (429, "rate_limit_exceeded", Some(7)));
    }
}
