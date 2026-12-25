//! Uptime reporting cadence.

/// How often the firmware reports its uptime, in seconds.
pub const UPTIME_REPORT_INTERVAL_SECS: u32 = 10;

/// Decides when the uptime attribute is due to be reported.
///
/// The reporter works on monotonic seconds since boot. The first sample is
/// reported immediately; later samples are reported once at least the interval
/// has elapsed since the previous report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UptimeReporter {
    interval_secs: u32,
    last_reported_secs: Option<u32>,
}

impl UptimeReporter {
    /// Report uptime every 10 seconds.
    pub const fn every_10_seconds() -> Self {
        Self::new(UPTIME_REPORT_INTERVAL_SECS)
    }

    /// Report uptime at most once per `interval_secs`.
    pub const fn new(interval_secs: u32) -> Self {
        Self {
            interval_secs,
            last_reported_secs: None,
        }
    }

    /// Returns `uptime_secs` when a report is due and updates the cadence.
    pub fn poll(&mut self, uptime_secs: u32) -> Option<u32> {
        let due = match self.last_reported_secs {
            Some(last) => uptime_secs.saturating_sub(last) >= self.interval_secs,
            None => true,
        };

        if !due {
            return None;
        }

        self.last_reported_secs = Some(uptime_secs);

        Some(uptime_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_immediately_then_every_ten_seconds() {
        let mut reporter = UptimeReporter::every_10_seconds();

        assert_eq!(reporter.poll(37), Some(37));
        assert_eq!(reporter.poll(38), None);
        assert_eq!(reporter.poll(46), None);
        assert_eq!(reporter.poll(47), Some(47));
        assert_eq!(reporter.poll(56), None);
        assert_eq!(reporter.poll(57), Some(57));
    }

    #[test]
    fn reports_actual_seconds_since_boot() {
        let mut reporter = UptimeReporter::new(3);

        assert_eq!(reporter.poll(10), Some(10));
        assert_eq!(reporter.poll(12), None);
        assert_eq!(reporter.poll(13), Some(13));
    }

    #[test]
    fn saturates_instead_of_reporting_after_clock_wrap() {
        let mut reporter = UptimeReporter::new(10);

        assert_eq!(reporter.poll(u32::MAX - 5), Some(u32::MAX - 5));
        assert_eq!(reporter.poll(u32::MAX), None);
        assert_eq!(reporter.poll(0), None);
    }
}
