//! Bounded daemon-only tracing history. A slow reader never stalls a writer.
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, Write},
    sync::Mutex,
};
static LOG: Mutex<(u64, VecDeque<String>)> = Mutex::new((0, VecDeque::new()));
const CAPACITY: usize = 128;
pub fn read(since: Option<u64>) -> anyhow::Result<Value> {
    let log = LOG
        .lock()
        .map_err(|_| anyhow::anyhow!("logging unavailable"))?;
    let start = log.0 - log.1.len() as u64;
    let after = since.unwrap_or(start);
    anyhow::ensure!((start..=log.0).contains(&after), "resync_required");
    let cursor = log.0;
    let messages = log
        .1
        .iter()
        .skip((after - start) as usize)
        .cloned()
        .collect::<Vec<_>>();
    drop(log);
    let events = messages
        .into_iter()
        .enumerate()
        .map(|(i, message)| json!({"cursor":after+i as u64+1,"message":message}))
        .collect::<Vec<_>>();
    Ok(json!({"cursor":cursor,"events":events}))
}
#[derive(Default)]
pub struct Writer;
impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Ok(mut log) = LOG.try_lock() {
            if log.1.len() >= CAPACITY {
                log.1.pop_front();
            }
            log.0 += 1;
            log.1.push_back(
                String::from_utf8_lossy(&buf[..buf.len().min(4096)])
                    .trim_end()
                    .to_owned(),
            );
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
