use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct EntryKey(u64);

#[derive(Debug, Default)]
pub struct SpendWindowCounter {
    entries: Vec<(Instant, i64, u64)>,
    next_key: u64,
}

impl SpendWindowCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, cents: i64) -> EntryKey {
        self.push_at(cents, Instant::now())
    }

    pub fn push_at(&mut self, cents: i64, at: Instant) -> EntryKey {
        let key = self.next_key;
        self.next_key += 1;
        self.entries.push((at, cents, key));
        EntryKey(key)
    }

    pub fn reconcile(&mut self, key: EntryKey, actual_cents: i64) {
        if let Some((_, cents, _)) = self.entries.iter_mut().find(|(_, _, k)| *k == key.0) {
            *cents = actual_cents;
        }
    }

    pub fn sum_in_window(&mut self, window: Duration) -> i64 {
        self.sum_in_window_at(window, Instant::now())
    }

    pub fn sum_in_window_at(&mut self, window: Duration, now: Instant) -> i64 {
        let cutoff = now.checked_sub(window).unwrap_or(now);
        self.entries.retain(|(ts, _, _)| *ts >= cutoff);
        self.entries.iter().map(|(_, c, _)| *c).sum()
    }
}
