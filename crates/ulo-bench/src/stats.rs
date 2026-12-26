//! Small statistics helpers for timing samples.

use std::time::Duration;

/// A growable set of duration samples with percentile queries.
#[derive(Debug, Clone, Default)]
pub struct Samples {
    millis: Vec<f64>,
}

impl Samples {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            millis: Vec::with_capacity(capacity),
        }
    }

    pub fn push(&mut self, sample: Duration) {
        self.millis.push(sample.as_secs_f64() * 1000.0);
    }

    pub fn push_millis(&mut self, millis: f64) {
        self.millis.push(millis);
    }

    pub fn len(&self) -> usize {
        self.millis.len()
    }

    pub fn is_empty(&self) -> bool {
        self.millis.is_empty()
    }

    /// Nearest-rank percentile in milliseconds. `None` without samples.
    pub fn percentile_ms(&self, percentile: f64) -> Option<f64> {
        if self.millis.is_empty() {
            return None;
        }
        let mut sorted = self.millis.clone();
        sorted.sort_by(f64::total_cmp);
        let rank = (percentile.clamp(0.0, 100.0) / 100.0 * sorted.len() as f64).ceil() as usize;
        Some(sorted[rank.clamp(1, sorted.len()) - 1])
    }

    pub fn mean_ms(&self) -> Option<f64> {
        if self.millis.is_empty() {
            return None;
        }
        Some(self.millis.iter().sum::<f64>() / self.millis.len() as f64)
    }
}

/// Converts frame timestamps into the intervals between neighbours.
pub fn intervals(timestamps: &[Duration]) -> Samples {
    let mut samples = Samples::with_capacity(timestamps.len().saturating_sub(1));
    for pair in timestamps.windows(2) {
        samples.push(pair[1].saturating_sub(pair[0]));
    }
    samples
}

pub fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(values: &[f64]) -> Samples {
        let mut s = Samples::default();
        for v in values {
            s.push_millis(*v);
        }
        s
    }

    #[test]
    fn empty_samples_have_no_percentile() {
        assert_eq!(Samples::default().percentile_ms(50.0), None);
        assert_eq!(Samples::default().mean_ms(), None);
    }

    #[test]
    fn nearest_rank_percentiles() {
        let s = samples(&[5.0, 1.0, 4.0, 2.0, 3.0]);
        assert_eq!(s.percentile_ms(0.0), Some(1.0));
        assert_eq!(s.percentile_ms(50.0), Some(3.0));
        assert_eq!(s.percentile_ms(95.0), Some(5.0));
        assert_eq!(s.percentile_ms(100.0), Some(5.0));
        assert_eq!(s.mean_ms(), Some(3.0));
    }

    #[test]
    fn intervals_between_timestamps() {
        let t = [10, 26, 43].map(Duration::from_millis);
        let s = intervals(&t);
        assert_eq!(s.len(), 2);
        assert_eq!(s.percentile_ms(100.0), Some(17.0));
        assert!(intervals(&t[..1]).is_empty());
    }
}
