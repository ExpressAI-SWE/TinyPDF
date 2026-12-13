use super::{Raster, TILE};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

const MIB: usize = 1024 * 1024;
pub(crate) const DETAIL: usize = 8 * MIB;
pub(crate) const PREVIEWS: usize = 4 * MIB;
pub(crate) const THUMBNAILS: usize = 2 * MIB;
const TRANSIT: usize = 2 * TILE as usize * TILE as usize * 4;

// A lease covers both the worker allocation and its wait in the UI queue.
// Only the document thread waits for capacity. The UI never waits for pixels.
#[derive(Default)]
pub(super) struct Budget {
    pending: Mutex<Vec<Raster>>,
    available: Condvar,
}

pub(crate) struct Lease {
    budget: Arc<Budget>,
    key: Raster,
    pub ready: Instant,
}

impl Budget {
    pub(super) fn reserve(self: &Arc<Self>, key: Raster) -> Option<Lease> {
        let mut pending = self.pending.lock().unwrap();
        loop {
            if pending.contains(&key) {
                return None;
            }
            if pending.len() < 8
                && pending.iter().map(|r| r.bytes()).sum::<usize>() + key.bytes() <= TRANSIT
            {
                pending.push(key);
                return Some(Lease {
                    budget: self.clone(),
                    key,
                    ready: Instant::now(),
                });
            }
            pending = self.available.wait(pending).unwrap();
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.budget
            .pending
            .lock()
            .unwrap()
            .retain(|k| *k != self.key);
        self.budget.available.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_results_share_one_slot_until_delivery_or_cancellation() {
        let budget = Arc::new(Budget::default());
        let key = Raster {
            tab: 1,
            renderer: crate::pdf::Renderer::Pdfium,
            page: 0,
            rotation: 0,
            revision: 0,
            full_width: TILE,
            full_height: TILE,
            x: 0,
            y: 0,
            preview: false,
            thumbnail: false,
        };
        let lease = budget.reserve(key).unwrap();
        assert!(budget.reserve(key).is_none());
        let other = budget.reserve(Raster { revision: 1, ..key }).unwrap();
        assert_eq!(key.bytes() * 2, TRANSIT);
        drop((lease, other));
        assert!(budget.reserve(key).is_some());
        assert!(budget.pending.lock().unwrap().is_empty());
    }
}
