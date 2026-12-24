//! Records that survive a crash: list numbering, the unfinished attempt and the log.
//!
//! The directory and formats are shared with the `omni-z` command line tools, so the two
//! can never drive the machine together or miss each other's faults.

use crate::Fault;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Sequence {
    /// The number for the next list, never the same twice in a row.
    fn next(&mut self) -> Result<u8, Fault>;
}

pub struct Store {
    dir: PathBuf,
    _lock: File,
    last: u8,
}

fn fault(e: impl std::fmt::Display) -> Fault {
    Fault::Store(e.to_string())
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, Fault> {
        fs::create_dir_all(dir).map_err(fault)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))
            .map_err(fault)?;
        lock.try_lock()
            .map_err(|_| Fault::Store("another program is using the laser".into()))?;
        // An empty token tells `omni-z stop` that it cannot stop this program.
        lock.set_len(0).map_err(fault)?;
        let last = match fs::read_to_string(dir.join("last-data-seq")) {
            Ok(s) => s
                .trim()
                .parse()
                .ok()
                .filter(|n| (1..=15).contains(n))
                .ok_or_else(|| fault("saved list number is damaged"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 1,
            Err(e) => return Err(fault(e)),
        };
        Ok(Self {
            dir: dir.into(),
            _lock: lock,
            last,
        })
    }

    fn pending_path(&self) -> PathBuf {
        self.dir.join("unconfirmed.json")
    }

    fn sync(&self) -> Result<(), Fault> {
        File::open(&self.dir)
            .and_then(|d| d.sync_all())
            .map_err(fault)
    }

    /// Notes that the laser is about to run. Refused while an earlier run is unexplained.
    pub fn begin(&self, what: &str) -> Result<(), Fault> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.pending_path())
            .map_err(|_| Fault::Store("an earlier run needs inspection".into()))?;
        write!(f, "{}", json!({"action": what, "time": now()})).map_err(fault)?;
        f.sync_all().map_err(fault)?;
        self.sync()
    }

    /// The run ended well, or a person has inspected the machine.
    pub fn settle(&self) -> Result<(), Fault> {
        match File::open(self.dir.join("last-data-seq")) {
            Ok(number) => number.sync_all().map_err(fault)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fault(e)),
        }
        fs::remove_file(self.pending_path()).map_err(fault)?;
        self.sync()
    }

    /// What was running when something went wrong, if anything.
    pub fn pending(&self) -> Option<String> {
        let text = match fs::read_to_string(self.pending_path()) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(format!("unreadable record: {e}")),
        };
        let action = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["action"].as_str().map(str::to_owned));
        Some(action.unwrap_or_else(|| "earlier run".into()))
    }

    pub fn log(&self, event: &str, detail: impl Serialize) -> Result<(), Fault> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("events.jsonl"))
            .map_err(fault)?;
        let line = json!({"time": now(), "event": event, "detail": detail});
        writeln!(f, "{line}").map_err(fault)?;
        f.sync_data().map_err(fault)
    }
}

impl Sequence for Store {
    fn next(&mut self) -> Result<u8, Fault> {
        self.last = self.last % 15 + 1;
        let tmp = self.dir.join("sequence.tmp");
        fs::write(&tmp, self.last.to_string()).map_err(fault)?;
        fs::rename(tmp, self.dir.join("last-data-seq")).map_err(fault)?;
        Ok(self.last)
    }
}
