//! Pure EWMA math — no I/O, no clock. The rigorously-tested core.

/// Running EWMA mean + variance for one series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Baseline {
    pub mean: f64,
    pub var: f64,
    pub count: u64,
}

impl Default for Baseline {
    fn default() -> Self {
        Self { mean: 0.0, var: 0.0, count: 0 }
    }
}

impl Baseline {
    /// Fold one observation into the EWMA using West's incremental variance.
    pub fn update(&mut self, x: f64, alpha: f64) {
        if self.count == 0 {
            self.mean = x;
            self.var = 0.0;
            self.count = 1;
            return;
        }
        let delta = x - self.mean;
        self.mean += alpha * delta;
        self.var = (1.0 - alpha) * (self.var + alpha * delta * delta);
        self.count += 1;
    }

    pub fn std(&self) -> f64 {
        self.var.max(0.0).sqrt()
    }

    /// One-sided high-outlier test. Returns `Some(z)` when `x` is anomalously
    /// HIGH and the baseline is warm enough; otherwise `None`.
    ///
    /// Rules:
    ///   - below `min_observations` samples → never flag (cold-start guard).
    ///   - std == 0 (no variation seen) → never flag (conservative; avoids
    ///     divide-by-zero and the degenerate constant series).
    ///   - else flag iff (x - mean) / std > k.
    pub fn flag_high(&self, x: f64, k: f64, min_observations: u64) -> Option<f64> {
        if self.count < min_observations {
            return None;
        }
        let s = self.std();
        if s <= 0.0 {
            return None;
        }
        let z = (x - self.mean) / s;
        if z > k {
            Some(z)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_observation_sets_mean_zero_var() {
        let mut b = Baseline::default();
        b.update(100.0, 0.3);
        assert_eq!(b.mean, 100.0);
        assert_eq!(b.var, 0.0);
        assert_eq!(b.count, 1);
    }

    #[test]
    fn steady_series_has_mean_near_value_and_small_std() {
        let mut b = Baseline::default();
        for _ in 0..100 {
            b.update(100.0, 0.3);
        }
        assert!((b.mean - 100.0).abs() < 1e-9);
        assert!(b.std() < 1e-6);
    }

    #[test]
    fn cold_start_never_flags() {
        let mut b = Baseline::default();
        for _ in 0..5 {
            b.update(100.0, 0.3);
        }
        // huge value, but only 5 samples < min_observations=20
        assert_eq!(b.flag_high(10_000.0, 3.0, 20), None);
    }

    #[test]
    fn zero_variance_never_flags() {
        let mut b = Baseline::default();
        for _ in 0..50 {
            b.update(100.0, 0.3);
        }
        // perfectly constant series → std 0 → conservative no-flag
        assert_eq!(b.flag_high(10_000.0, 3.0, 20), None);
    }

    #[test]
    fn clear_outlier_flags_with_positive_z() {
        let mut b = Baseline::default();
        // build a baseline with mild noise so std > 0
        let samples = [100.0, 110.0, 90.0, 105.0, 95.0, 100.0, 108.0, 92.0];
        for _ in 0..6 {
            for &s in &samples {
                b.update(s, 0.3);
            }
        }
        let z = b.flag_high(1000.0, 3.0, 20).expect("1000 is a clear high outlier");
        assert!(z > 3.0);
    }

    #[test]
    fn normal_value_does_not_flag() {
        let mut b = Baseline::default();
        let samples = [100.0, 110.0, 90.0, 105.0, 95.0, 100.0, 108.0, 92.0];
        for _ in 0..6 {
            for &s in &samples {
                b.update(s, 0.3);
            }
        }
        assert_eq!(b.flag_high(103.0, 3.0, 20), None);
    }

    #[test]
    fn low_outlier_never_flags_one_sided() {
        let mut b = Baseline::default();
        let samples = [100.0, 110.0, 90.0, 105.0, 95.0];
        for _ in 0..10 {
            for &s in &samples {
                b.update(s, 0.3);
            }
        }
        assert_eq!(b.flag_high(1.0, 3.0, 20), None); // low values are not anomalies here
    }
}
