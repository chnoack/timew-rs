//! Shared helpers for the integration tests: a throwaway Timewarrior
//! directory (configuration and database in one place, as with
//! `$TIMEWARRIORDB`) that is removed again when the test ends.

#![allow(dead_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use timew_core::database::Database;
use timew_core::datetime::make_local;
use timew_core::interval::{Interval, year_month_of};
use timew_core::paths::Paths;
use timew_core::range::{Epoch, Range};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub struct TempDb {
    pub root: PathBuf,
    pub paths: Paths,
}

impl TempDb {
    /// An empty directory with an empty `data` directory in it.
    pub fn new() -> TempDb {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("timew-core-it-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        let paths = Paths { config_dir: root.clone(), db_dir: root.clone() };
        TempDb { root, paths }
    }

    /// Write `timewarrior.cfg`.
    pub fn config(&self, contents: &str) {
        fs::write(self.paths.config_file(), contents).unwrap();
    }

    /// The path of a file in the data directory.
    pub fn data_file(&self, name: &str) -> PathBuf {
        self.paths.data_dir().join(name)
    }

    /// The data file the interval starting at `start` belongs in.
    pub fn month_file(&self, start: Epoch) -> PathBuf {
        let (y, m) = year_month_of(start);
        self.data_file(&format!("{y:04}-{m:02}.data"))
    }

    /// Write the intervals to the files of their months, one per line, as
    /// another program would (no `tags.data`).
    pub fn store(&self, intervals: &[&Interval]) {
        for iv in intervals {
            let file = self.month_file(iv.range.start);
            let mut text = fs::read_to_string(&file).unwrap_or_default();
            text.push_str(&iv.serialize());
            text.push('\n');
            fs::write(file, text).unwrap();
        }
    }

    pub fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.data_file(name)).ok()
    }

    /// What is stored now, read fresh from disk, newest first.
    pub fn stored(&self) -> Vec<Interval> {
        Database::open(self.paths.data_dir()).unwrap().intervals().unwrap().to_vec()
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// An interval with tags.
pub fn iv(start: Epoch, end: Epoch, tags: &[&str]) -> Interval {
    let mut i = Interval::new(Range::new(start, end));
    for t in tags {
        i.add_tag(*t);
    }
    i
}

/// A local time on 2025-03-03, a Monday with no daylight saving change
/// near it in any common time zone.
pub fn mar3(hour: i64, minute: i64) -> Epoch {
    make_local(2025, 3, 3, hour, minute, 0)
}
