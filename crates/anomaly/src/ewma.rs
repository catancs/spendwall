//! Pure EWMA math — no I/O. Filled in by Task T66.

/// Running EWMA mean + variance for one series. Body filled in by T66.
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
