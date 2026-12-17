use std::num::NonZeroU64;
use std::time::Duration;

use crate::utils::get_monotonic_time;

const MIN_SAFETY_MARGIN_NS: u64 = 250_000;
const DEFAULT_SAFETY_MARGIN_NS: u64 = 500_000;
const MAX_SAFETY_MARGIN_NS: u64 = 2_500_000;
const SLIP_TOLERANCE_NS: u64 = 1_000_000;

#[derive(Debug)]
pub struct FrameClock {
    last_presentation_time: Option<Duration>,
    refresh_interval_ns: Option<NonZeroU64>,
    vrr: bool,
    render_time_ewma_ns: u64,
    safety_margin_ns: u64,
    consecutive_on_time: u32,
}

impl FrameClock {
    pub fn new(refresh_interval: Option<Duration>, vrr: bool) -> Self {
        let refresh_interval_ns = if let Some(interval) = &refresh_interval {
            assert_eq!(interval.as_secs(), 0);
            Some(NonZeroU64::new(interval.subsec_nanos().into()).unwrap())
        } else {
            None
        };

        Self {
            last_presentation_time: None,
            refresh_interval_ns,
            vrr,
            render_time_ewma_ns: 0,
            safety_margin_ns: DEFAULT_SAFETY_MARGIN_NS,
            consecutive_on_time: 0,
        }
    }

    pub fn refresh_interval(&self) -> Option<Duration> {
        self.refresh_interval_ns
            .map(|r| Duration::from_nanos(r.get()))
    }

    pub fn set_vrr(&mut self, vrr: bool) {
        if self.vrr == vrr {
            return;
        }

        self.vrr = vrr;
        self.last_presentation_time = None;
    }

    pub fn vrr(&self) -> bool {
        self.vrr
    }

    pub fn presented(&mut self, presentation_time: Duration) {
        if presentation_time.is_zero() {
            // Not interested in these.
            return;
        }

        self.last_presentation_time = Some(presentation_time);
    }

    /// Updates the exponential moving average of compositor + GPU frame render time.
    pub fn record_render_duration(&mut self, duration: Duration) {
        let ns = duration.as_nanos().min(u128::from(u64::MAX)) as u64;
        if self.render_time_ewma_ns == 0 {
            self.render_time_ewma_ns = ns;
        } else {
            self.render_time_ewma_ns = (self.render_time_ewma_ns * 7 + ns) / 8;
        }
    }

    /// Adjusts the adaptive safety margin based on whether the frame hit its target vblank.
    pub fn record_presentation_result(&mut self, actual: Duration, target: Duration) {
        if actual.is_zero() || target.is_zero() {
            return;
        }

        if actual > target + Duration::from_nanos(SLIP_TOLERANCE_NS) {
            self.safety_margin_ns =
                (self.safety_margin_ns + 250_000).min(MAX_SAFETY_MARGIN_NS);
            self.consecutive_on_time = 0;
        } else {
            self.consecutive_on_time = self.consecutive_on_time.saturating_add(1);
            if self.consecutive_on_time >= 60 {
                self.safety_margin_ns = self
                    .safety_margin_ns
                    .saturating_sub(50_000)
                    .max(MIN_SAFETY_MARGIN_NS);
                self.consecutive_on_time = 0;
            }
        }
    }

    /// Returns the EWMA render duration plus adaptive vblank safety margin.
    pub fn estimated_render_budget(&self) -> Duration {
        Duration::from_nanos(self.render_time_ewma_ns.saturating_add(self.safety_margin_ns))
    }

    pub fn next_presentation_time(&self) -> Duration {
        let mut now = get_monotonic_time();

        let Some(refresh_interval_ns) = self.refresh_interval_ns else {
            return now;
        };
        let Some(last_presentation_time) = self.last_presentation_time else {
            return now;
        };

        let refresh_interval_ns = refresh_interval_ns.get();

        if now <= last_presentation_time {
            // Got an early VBlank.
            let orig_now = now;
            now += Duration::from_nanos(refresh_interval_ns);

            if now < last_presentation_time {
                // Not sure when this can happen.
                error!(
                    now = ?orig_now,
                    ?last_presentation_time,
                    "got a 2+ early VBlank, {:?} until presentation",
                    last_presentation_time - now,
                );
                now = last_presentation_time + Duration::from_nanos(refresh_interval_ns);
            }
        }

        let since_last = now - last_presentation_time;
        let since_last_ns =
            since_last.as_secs() * 1_000_000_000 + u64::from(since_last.subsec_nanos());
        let mut to_next_ns = (since_last_ns / refresh_interval_ns + 1) * refresh_interval_ns;

        if !self.vrr && self.render_time_ewma_ns > 0 {
            let max_budget = (refresh_interval_ns * 3) / 4;
            let budget_ns =
                (self.estimated_render_budget().as_nanos().min(u128::from(u64::MAX)) as u64)
                    .min(max_budget);
            let remaining_ns = to_next_ns.saturating_sub(since_last_ns);
            if remaining_ns < budget_ns {
                to_next_ns += refresh_interval_ns;
            }
        }

        // If VRR is enabled and more than one frame passed since last presentation, assume that we
        // can present immediately.
        if self.vrr && to_next_ns > refresh_interval_ns {
            now
        } else {
            last_presentation_time + Duration::from_nanos(to_next_ns)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ewma_convergence_and_budget() {
        let mut clock = FrameClock::new(Some(Duration::from_nanos(5_555_555)), false);
        assert_eq!(
            clock.estimated_render_budget(),
            Duration::from_nanos(DEFAULT_SAFETY_MARGIN_NS)
        );

        clock.record_render_duration(Duration::from_micros(1_600));
        assert_eq!(clock.render_time_ewma_ns, 1_600_000);

        for _ in 0..32 {
            clock.record_render_duration(Duration::from_micros(800));
        }
        assert!(clock.render_time_ewma_ns < 850_000);
        assert!(clock.render_time_ewma_ns >= 800_000);
    }

    #[test]
    fn safety_margin_widens_on_slip_and_tightens_on_streak() {
        let mut clock = FrameClock::new(Some(Duration::from_nanos(5_555_555)), false);
        let initial = clock.safety_margin_ns;

        // Slipped vblank by > 1ms widens margin.
        clock.record_presentation_result(
            Duration::from_millis(12),
            Duration::from_millis(10),
        );
        assert_eq!(clock.safety_margin_ns, initial + 250_000);

        // 60 consecutive on-time frames tightens margin.
        for _ in 0..60 {
            clock.record_presentation_result(
                Duration::from_millis(10),
                Duration::from_millis(10),
            );
        }
        assert_eq!(clock.safety_margin_ns, initial + 200_000);

        // Slips clamp at MAX_SAFETY_MARGIN_NS.
        for _ in 0..20 {
            clock.record_presentation_result(
                Duration::from_millis(15),
                Duration::from_millis(10),
            );
        }
        assert_eq!(clock.safety_margin_ns, MAX_SAFETY_MARGIN_NS);

        // Long on-time streaks clamp at MIN_SAFETY_MARGIN_NS.
        for _ in 0..60 * 100 {
            clock.record_presentation_result(
                Duration::from_millis(10),
                Duration::from_millis(10),
            );
        }
        assert_eq!(clock.safety_margin_ns, MIN_SAFETY_MARGIN_NS);
    }
}
