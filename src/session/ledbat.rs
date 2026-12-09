//! The delay bookkeeping shared by the two LEDBAT-style controllers (RFC 6817): the shell
//! window (`session::pace`) and SFTP transfers (`sftp::flow`). Each keeps its own constants and
//! decides for itself what to do with the queueing delay; this only tracks the link's own delay
//! and the once-per-round-trip limit on halving.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) struct LinkDelay {
    /// Lowest round trip per interval, newest last.
    base: VecDeque<(Instant, Duration)>,
    /// How long one record covers, and how many are kept.
    interval: Duration,
    intervals: usize,
    /// When the window was last halved, so it is halved at most once per round trip.
    last_halved: Option<Instant>,
}

impl LinkDelay {
    pub(crate) fn new(interval: Duration, intervals: usize) -> Self {
        Self { base: VecDeque::new(), interval, intervals, last_halved: None }
    }

    /// Whether no delay sample has been recorded yet.
    pub(crate) fn is_empty(&self) -> bool {
        self.base.is_empty()
    }

    /// The lowest round trip of the records still within the base-delay window, if any.
    pub(crate) fn current_base(&self, now: Instant) -> Option<Duration> {
        let max_age = self.interval.saturating_mul(self.intervals as u32);
        self.base
            .iter()
            .filter(|(since, _)| now.saturating_duration_since(*since) < max_age)
            .map(|(_, d)| *d)
            .min()
    }

    /// Record a round trip of `rtt`. Returns the link's own delay: the lowest round trip of
    /// the records kept.
    pub(crate) fn sample(&mut self, rtt: Duration, now: Instant) -> Duration {
        // Expire buckets older than the full base-delay window so a route change (Wi-Fi to
        // cellular/VPN) or long idle gap doesn't pin an obsolete low delay until `intervals`
        // fresh buckets push it out.
        let max_age = self.interval.saturating_mul(self.intervals as u32);
        while self.base.front().is_some_and(|(since, _)| now.saturating_duration_since(*since) >= max_age) {
            self.base.pop_front();
        }
        match self.base.back_mut() {
            Some((since, lowest)) if now.saturating_duration_since(*since) < self.interval => *lowest = (*lowest).min(rtt),
            _ => {
                self.base.push_back((now, rtt));
                if self.base.len() > self.intervals {
                    self.base.pop_front();
                }
            }
        }
        self.base.iter().map(|(_, d)| *d).min().unwrap_or(rtt)
    }

    /// Whether the window may be halved now, at most once per round trip (`rtt`); if so, it
    /// counts as halved.
    pub(crate) fn halve(&mut self, rtt: Duration, now: Instant) -> bool {
        let may = self.last_halved.is_none_or(|at| now.duration_since(at) > rtt);
        if may {
            self.last_halved = Some(now);
        }
        may
    }

    /// The newest record: when it began and the lowest round trip in it.
    #[cfg(test)]
    pub(crate) fn back(&self) -> Option<&(Instant, Duration)> {
        self.base.back()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_base_delay_expires_by_age_after_an_idle_gap_or_route_change() {
        let start = Instant::now();
        let mut delay = LinkDelay::new(Duration::from_secs(10), 6);
        assert_eq!(delay.sample(Duration::from_millis(15), start), Duration::from_millis(15));
        // Still within the 60 s window: the earlier low delay holds.
        assert_eq!(
            delay.sample(Duration::from_millis(90), start + Duration::from_secs(30)),
            Duration::from_millis(15),
        );
        // After an idle gap past 60 s (e.g. switched to a slower VPN/cellular route): the old
        // 15 ms bucket is expired immediately instead of lingering for six more active buckets.
        assert_eq!(
            delay.sample(Duration::from_millis(90), start + Duration::from_secs(65)),
            Duration::from_millis(90),
        );
    }
}
