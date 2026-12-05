//! Only competing first lookups of one registered buffer share a build.
//! The registry holds its ticket until publication or invalidation. Other
//! registrations, including a replacement at the same address, are independent.
use std::sync::{Arc, Mutex, OnceLock};

pub(super) struct Pending<T>(OnceLock<Arc<Ticket<T>>>);
pub(super) struct Ticket<T>(Mutex<Option<Arc<T>>>);

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self(OnceLock::new())
    }
}

impl<T> Pending<T> {
    pub(super) fn ticket(&self) -> Arc<Ticket<T>> {
        self.0
            .get_or_init(|| Arc::new(Ticket(Mutex::new(None))))
            .clone()
    }

    /// Called under the registry's write lock, before publishing the result.
    pub(super) fn finish(&mut self, ticket: &Arc<Ticket<T>>) -> bool {
        if !self
            .0
            .get()
            .is_some_and(|current| Arc::ptr_eq(current, ticket))
        {
            return false;
        }
        self.invalidate();
        true
    }

    pub(super) fn invalidate(&mut self) {
        self.0.take();
    }
}

impl<T> Ticket<T> {
    /// The builder runs without the registry lock. A failed allocation
    /// leaves the slot empty so the next lookup can retry.
    pub(super) fn make(&self, build: impl FnOnce() -> Option<Arc<T>>) -> Option<(Arc<T>, bool)> {
        let mut result = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = &*result {
            return Some((value.clone(), true));
        }
        let value = build()?;
        *result = Some(value.clone());
        Some((value, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn concurrent_buffer_requests_share_one_successful_allocation() {
        let registration = Pending::<usize>::default();
        let start = Barrier::new(8);
        let calls = AtomicUsize::new(0);
        let values = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let ticket = registration.ticket();
                        start.wait();
                        ticket
                            .make(|| Some(Arc::new(calls.fetch_add(1, Ordering::Relaxed))))
                            .unwrap()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(calls.into_inner(), 1);
        assert!(values.iter().all(|(v, _)| Arc::ptr_eq(&values[0].0, v)));
        assert_eq!(values.iter().filter(|(_, shared)| *shared).count(), 7);
    }

    #[test]
    fn a_replaced_registration_cannot_publish_a_stale_result() {
        let mut registration = Pending::<u8>::default();
        let old = registration.ticket();
        let (begun, began) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let value = old
                .make(|| {
                    begun.send(()).unwrap();
                    released.recv().unwrap();
                    Some(Arc::new(1))
                })
                .unwrap();
            (old, value)
        });
        began.recv().unwrap();
        registration.invalidate();
        let new = registration.ticket();
        assert!(new.make(|| None).is_none());
        let current = new.make(|| Some(Arc::new(2))).unwrap();
        release.send(()).unwrap();
        let (stale, value) = worker.join().unwrap();
        assert_eq!(*value.0, 1);
        assert!(!registration.finish(&stale));
        assert!(registration.finish(&new));
        assert_eq!(*current.0, 2);
        assert!(!registration.finish(&new));
    }
}
