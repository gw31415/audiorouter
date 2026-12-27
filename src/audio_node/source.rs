use super::*;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Blocked {
    pub id: String,
    pub generation: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Inventory {
    pub state: String,
    pub items: Vec<Item>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Catalog {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(skip)]
    pub revision: u64,
    pub items: Vec<Item>,
    pub blocked: Vec<Blocked>,
}
fn id(s: &str) -> Result<CString> {
    ensure!((1..=4096).contains(&s.len()), "invalid node identifier");
    Ok(CString::new(s)?)
}
impl Catalog {
    pub(super) fn decode(bytes: &[u8], revision: u64) -> Result<Self> {
        ensure!(revision != 0, "zero catalog revision");
        let mut result: Catalog = serde_json::from_slice(bytes)?;
        let mut items = HashSet::new();
        for item in &result.items {
            id(&item.id)?;
            ensure!(
                items.insert(&item.id) && !item.name.contains('\0'),
                "invalid catalog item"
            );
        }
        let mut events = HashSet::new();
        for event in &result.blocked {
            id(&event.id)?;
            let generation = event.generation.parse::<u64>()?;
            ensure!(
                generation != 0
                    && generation.to_string() == event.generation
                    && events.insert((&event.id, generation)),
                "invalid refusal record"
            );
        }
        result.revision = revision;
        Ok(result)
    }
}
#[derive(Clone)]
pub struct Provider(pub(super) Arc<Image>, pub(super) &'static std::ffi::CStr);
impl Provider {
    pub fn inventory(&self) -> Result<Inventory> {
        ensure!(
            self.0.api.capabilities & PREVIEW != 0,
            "preview unsupported"
        );
        let Some(c) = self.snapshot(None)? else {
            return Ok(Inventory {
                state: "offline".into(),
                items: vec![],
            });
        };
        ensure!(
            c.blocked.is_empty(),
            "unexpected refusal records in preview"
        );
        let state = c.status.context("missing inventory status")?;
        ensure!(
            !state.is_empty() && !state.contains('\0'),
            "invalid inventory status"
        );
        Ok(Inventory {
            state,
            items: c.items,
        })
    }
    pub fn catalog(&self, sink: &str) -> Result<Catalog> {
        self.snapshot(Some(&id(sink)?))?
            .context("AudioNode offline (-6)")
    }
    fn snapshot(&self, sink: Option<&CString>) -> Result<Option<Catalog>> {
        let sink = sink.map_or(null(), |s| s.as_ptr());
        let _guard = lock();
        let read = self.0.api.catalog.context("no catalog")?;
        for _ in 0..3 {
            let (mut n, mut revision) = (0, 0);
            // SAFETY: size query followed by a bounded fill; neither retains pointers.
            let status =
                unsafe { read(self.1.as_ptr(), sink, null_mut(), 0, &mut n, &mut revision) };
            if status == -6 {
                return Ok(None);
            }
            check(status)?;
            ensure!(
                (1..=1048576).contains(&n) && revision != 0,
                "invalid catalog size or revision"
            );
            let mut bytes = vec![0; n as usize];
            let (mut actual, mut current) = (0, 0);
            let status = unsafe {
                read(
                    self.1.as_ptr(),
                    sink,
                    bytes.as_mut_ptr(),
                    n,
                    &mut actual,
                    &mut current,
                )
            };
            if status == -6 {
                return Ok(None);
            }
            if status == -7 {
                continue;
            }
            check(status)?;
            if actual != n || current != revision {
                continue;
            }
            return Catalog::decode(&bytes, current).map(Some);
        }
        bail!("unstable AudioNode catalog")
    }
    pub fn acknowledge(&self, sink: &str, revision: u64) -> Result<()> {
        let sink = id(sink)?;
        ensure!(revision != 0, "zero revision");
        let _guard = lock();
        check(unsafe {
            self.0.api.acknowledge.context("no acknowledgment")?(
                self.1.as_ptr(),
                sink.as_ptr(),
                revision,
            )
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        sink: &str,
        ids: &[String],
        revision: u64,
        generation: u64,
        rate: u32,
        channels: u32,
        max_frames: u32,
    ) -> Result<(Control, Source)> {
        let sink = id(sink)?;
        ensure!(
            if self.0.api.capabilities & SELECTION == 0 {
                ids.is_empty() && revision == 0 && generation == 0
            } else {
                (1..=1024).contains(&ids.len())
                    && ids.iter().collect::<HashSet<_>>().len() == ids.len()
                    && revision != 0
                    && generation != 0
            },
            "invalid selection"
        );
        let strings = ids.iter().map(|s| id(s)).collect::<Result<Vec<_>>>()?;
        let pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        let cfg = Config {
            size: size_of::<Config>() as u32,
            kind: SOURCE,
            rate,
            channels,
            max_frames,
            selection_count: ids.len() as u32,
            node_id: self.1.as_ptr(),
            sink_id: sink.as_ptr(),
            selection: if pointers.is_empty() {
                null()
            } else {
                pointers.as_ptr()
            },
            revision,
            generation,
        };
        let instance = {
            let _guard = lock();
            self.0.create(&cfg)?
        };
        let shared = Arc::new(Shared {
            instance,
            deadline: AtomicU64::new(0),
            retired: AtomicBool::new(false),
        });
        Ok((
            Control(shared.clone()),
            Source {
                shared,
                stream: Stream::default(),
            },
        ))
    }
}
const CLOSED: u64 = u64::MAX;
#[cfg(target_os = "macos")]
pub(super) fn now() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return CLOSED;
    }
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}
#[cfg(not(target_os = "macos"))]
pub(super) fn now() -> u64 {
    0
}
pub(super) struct Shared {
    instance: Instance,
    pub(super) deadline: AtomicU64,
    retired: AtomicBool,
}
impl Shared {
    fn active(&self) -> bool {
        let d = self.deadline.load(Ordering::Acquire);
        d != 0 && d != CLOSED && now() < d
    }
    fn epoch(&self) -> u64 {
        let ctx = &self.instance;
        unsafe { ctx.image.api.epoch.unwrap()(ctx.ptr) }
    }
    fn close(&self) {
        self.deadline.store(CLOSED, Ordering::Release)
    }
}
pub struct Control(pub(super) Arc<Shared>);
impl Control {
    pub fn retired(&self) -> bool {
        self.0.retired.load(Ordering::Acquire)
    }
    pub fn renew(&mut self) -> Result<()> {
        let _guard = lock();
        let previous = self.0.deadline.load(Ordering::Acquire);
        let ctx = &self.0.instance;
        let renew = ctx.image.api.renew.unwrap();
        let start = now();
        let deadline = start.saturating_add(800_000_000);
        let limit = if previous == 0 { deadline } else { previous };
        let mut status = -3;
        if previous != CLOSED && start < limit && deadline > previous && deadline < CLOSED {
            status = unsafe { renew(ctx.ptr, deadline) };
            if status == 0
                && now() < limit
                && self
                    .0
                    .deadline
                    .compare_exchange(previous, deadline, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Ok(());
            }
        }
        self.0.close();
        unsafe { renew(ctx.ptr, 0) };
        check(if status == 0 { -3 } else { status })
    }
    pub fn revoke(&mut self) {
        self.0.close();
        let _guard = lock();
        let ctx = &self.0.instance;
        unsafe { ctx.image.api.renew.unwrap()(ctx.ptr, 0) };
    }
}
impl Drop for Control {
    fn drop(&mut self) {
        self.revoke();
        // Normal graph teardown drops Source first. If an old callback is still
        // pinned, transfer the final strong reference to a non-RT waiter.
        if Arc::strong_count(&self.0) > 1 {
            let shared = self.0.clone();
            std::thread::spawn(move || {
                while Arc::strong_count(&shared) > 1 {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
            });
        }
    }
}
pub struct Source {
    shared: Arc<Shared>,
    stream: Stream,
}
impl Drop for Source {
    fn drop(&mut self) {
        self.shared.retired.store(true, Ordering::Release)
    }
}
impl Source {
    pub fn skip(&mut self, frames: usize) {
        self.stream.skip(frames)
    }
    pub fn valid(&self, epoch: u64) -> bool {
        epoch != 0 && self.shared.epoch() == epoch && self.shared.active()
    }
    pub fn render(&mut self, dst: &mut [f32]) -> u64 {
        dst.fill(0.);
        let frames = dst.len() / self.shared.instance.channels;
        let epoch = if self.shared.active() {
            self.shared.epoch()
        } else {
            0
        };
        if epoch == 0 {
            self.skip(frames);
            return 0;
        }
        if !self.stream.run(&self.shared.instance, dst, epoch, &[]) {
            self.shared.close();
            return 0;
        }
        if self.valid(epoch) {
            epoch
        } else {
            dst.fill(0.);
            self.stream.previous = None;
            0
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Provider {
    pub(crate) fn fixture() -> Self {
        Self(
            Image::open(crate::inline_loader::fixture(SOURCE), SOURCE).unwrap(),
            NODE,
        )
    }
}
