//! One writer (engine), one reader (device callback). Edits own all storage,
//! including space for the previous graph. Return them to the engine for
//! destruction, including inline plugin teardown.
use super::*;

pub(super) type Edit<S> = Box<dyn FnMut(&mut S) + Send>;

pub(super) struct Live<S> {
    // Rust drops fields in declaration order. Close CPAL's AudioUnit before
    // releasing the private HAL device it uses, even on failed plan swaps.
    pub stream: Stream,
    _aggregate: Option<Arc<crate::app_tap::Aggregate>>,
    pub routes: Vec<usize>,
    pub invalid: Arc<AtomicBool>,
    updates: HeapProd<Edit<S>>,
    retired: HeapCons<Edit<S>>,
    pending: usize,
}

pub(super) struct Callback<S> {
    updates: HeapCons<Edit<S>>,
    retired: HeapProd<Edit<S>>,
    state: S,
}

impl<S> Callback<S> {
    pub fn begin(&mut self) -> &mut S {
        if let Some(mut edit) = self.updates.try_pop() {
            edit(&mut self.state);
            // Each submission reserves one slot in the return queue.
            if let Err(edit) = self.retired.try_push(edit) {
                // Unreachable by the reserved-slot invariant. Never
                // run arbitrary destructors on the render thread.
                std::mem::forget(edit);
            }
        }
        &mut self.state
    }
}

impl<S> Live<S> {
    pub fn open(
        state: S,
        routes: Vec<usize>,
        aggregate: Option<Arc<crate::app_tap::Aggregate>>,
        build: impl FnOnce(Callback<S>, Arc<AtomicBool>) -> Result<Stream, cpal::Error>,
    ) -> Result<Self, cpal::Error> {
        let (updates, callback, retired) = channel(state);
        let invalid = Arc::new(AtomicBool::new(false));
        let stream = build(callback, invalid.clone())?;
        Ok(Self {
            stream,
            _aggregate: aggregate,
            routes,
            invalid,
            updates,
            retired,
            pending: 0,
        })
    }

    pub fn applied(&self) -> bool {
        self.pending == 0 && !self.invalid.load(Ordering::Acquire)
    }

    pub fn collect(&mut self) -> bool {
        while self.retired.try_pop().is_some() {
            self.pending -= 1;
        }
        self.pending < QUEUE_SIZE
    }
}

pub(super) struct Changes<S> {
    pub unchanged: HashMap<String, Vec<usize>>,
    pub opened: HashMap<String, Live<S>>,
    pub edits: HashMap<String, (Vec<usize>, Edit<S>)>,
}

impl<S> Changes<S> {
    pub fn new() -> Self {
        Self {
            unchanged: HashMap::new(),
            opened: HashMap::new(),
            edits: HashMap::new(),
        }
    }

    pub fn commit(mut self, live: &mut HashMap<String, Live<S>>) {
        live.retain(|alias, stream| {
            if let Some(indices) = self.unchanged.remove(alias) {
                stream.routes = indices;
                return true;
            }
            let Some((indices, edit)) = self.edits.remove(alias) else {
                return false;
            };
            stream.routes = indices;
            assert!(stream.updates.try_push(edit).is_ok());
            stream.pending += 1;
            true
        });
        live.extend(self.opened);
    }
}

/// Precompute swap_remove indices on the engine thread. Each slot owns either
/// a new endpoint or the location of an existing one in the shrinking vector.
pub(super) struct Rewire<T> {
    pub unchanged: bool,
    slots: Vec<Result<T, usize>>,
    next: Vec<T>,
}

impl<T> Rewire<T> {
    pub fn new(previous_len: usize, entries: impl IntoIterator<Item = Result<T, usize>>) -> Self {
        let mut unchanged = true;
        let mut positions: Vec<_> = (0..previous_len).collect();
        let mut order = positions.clone();
        let mut slots: Vec<_> = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                unchanged &= matches!(&entry,Err(old) if *old==i);
                entry.map_err(|old| {
                    let index = positions[old];
                    let last = *order.last().unwrap();
                    positions[last] = index;
                    assert_eq!(order.swap_remove(index), old);
                    index
                })
            })
            .collect();
        slots.reverse();
        Self {
            unchanged: unchanged && slots.len() == previous_len,
            next: Vec::with_capacity(slots.len()),
            slots,
        }
    }

    pub fn apply(&mut self, current: &mut Vec<T>) {
        while let Some(entry) = self.slots.pop() {
            self.next
                .push(entry.unwrap_or_else(|index| current.swap_remove(index)));
        }
        std::mem::swap(current, &mut self.next);
    }
}

// Accommodate successive hotplug events within one device period. Pending
// counts both queues plus the edit currently being applied.
const QUEUE_SIZE: usize = 4;
pub(super) fn channel<S>(state: S) -> (HeapProd<Edit<S>>, Callback<S>, HeapCons<Edit<S>>) {
    let (updates, rx) = HeapRb::new(QUEUE_SIZE).split();
    let (tx, retired) = HeapRb::new(QUEUE_SIZE).split();
    (
        updates,
        Callback {
            updates: rx,
            retired: tx,
            state,
        },
        retired,
    )
}
