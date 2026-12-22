// SPDX-License-Identifier: 0BSD
//! What the downloads under way have received, told to the observer about
//! once a second, so a long download never looks stalled.
use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Write},
    sync::{Condvar, Mutex},
    time::Duration,
};

use crate::Observer;

/// A download under way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    /// Where the recipe names the source, such as `mk8 › ctgp-dx`.
    pub place: String,
    /// The bytes received so far.
    pub received: u64,
    /// The size the server announced, or the files' total for a
    /// `github_tree`, when known.
    pub size: Option<u64>,
}

impl fmt::Display for Download {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.place, readable_size(self.received))?;
        match self.size {
            Some(size) => write!(formatter, " of {}", readable_size(size)),
            None => Ok(()),
        }
    }
}

/// A size in bytes, as people read it: 812 B, 3.1 KiB, 2.1 GiB.
pub fn readable_size(size: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if size < 1024 {
        return format!("{size} B");
    }
    let mut value = size as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// The downloads under way, by job.
#[derive(Default)]
pub(crate) struct Tracker {
    downloads: Mutex<BTreeMap<usize, Download>>,
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl Tracker {
    /// A download of `job` begins.
    pub(crate) fn start(&self, job: usize, place: String, size: Option<u64>) -> Progress<'_> {
        if let Ok(mut downloads) = self.downloads.lock() {
            downloads.insert(
                job,
                Download {
                    place,
                    received: 0,
                    size,
                },
            );
        }
        Progress { tracker: self, job }
    }

    fn update(&self, job: usize, change: impl FnOnce(&mut Download)) {
        if let Ok(mut downloads) = self.downloads.lock()
            && let Some(download) = downloads.get_mut(&job)
        {
            change(download);
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<Download> {
        self.downloads
            .lock()
            .map(|downloads| downloads.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Tells `observer` the downloads under way every `every`, while there
    /// are any, until [`Tracker::stop`]; then once with none left.
    pub(crate) fn report(&self, observer: &dyn Observer, every: Duration) {
        let mut shown = false;
        let Ok(mut stopped) = self.stopped.lock() else {
            return;
        };
        while !*stopped {
            stopped = match self.wake.wait_timeout(stopped, every) {
                Ok((stopped, _)) => stopped,
                Err(_) => return,
            };
            let downloads = self.snapshot();
            if !downloads.is_empty() || shown {
                observer.downloads(&downloads);
            }
            shown = !downloads.is_empty();
        }
        if shown {
            observer.downloads(&[]);
        }
    }

    pub(crate) fn stop(&self) {
        if let Ok(mut stopped) = self.stopped.lock() {
            *stopped = true;
        }
        self.wake.notify_all();
    }
}

/// One download's progress. It leaves the list when dropped.
pub(crate) struct Progress<'a> {
    tracker: &'a Tracker,
    job: usize,
}

impl Progress<'_> {
    /// The size the server announced, unless the size is known already.
    pub(crate) fn announced(&self, size: Option<u64>) {
        self.tracker.update(self.job, |download| {
            download.size = download.size.or(size);
        });
    }

    fn received(&self, count: usize) {
        self.tracker.update(self.job, |download| {
            download.received += count as u64;
        });
    }
}

impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if let Ok(mut downloads) = self.tracker.downloads.lock() {
            downloads.remove(&self.job);
        }
    }
}

/// Counts the bytes written through it.
pub(crate) struct Counted<'a, W> {
    pub(crate) inner: W,
    pub(crate) progress: &'a Progress<'a>,
}

impl<W: Write> Write for Counted<'_, W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(buffer)?;
        self.progress.received(count);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_as_people_read_them() {
        assert_eq!(readable_size(812), "812 B");
        assert_eq!(readable_size(3 * 1024 + 100), "3.1 KiB");
        assert_eq!(readable_size(2_254_857_830), "2.1 GiB");
    }

    #[test]
    fn downloads_count_their_bytes_and_leave_when_done() {
        let tracker = Tracker::default();
        let progress = tracker.start(3, "mk8 › ctgp-dx".into(), None);
        progress.announced(Some(4096));
        let mut sink = Counted {
            inner: Vec::new(),
            progress: &progress,
        };
        sink.write_all(&[0; 1500]).unwrap();
        let tree = tracker.start(1, "sd › fps".into(), Some(10));
        tree.announced(Some(99));
        assert_eq!(
            tracker
                .snapshot()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["sd › fps 0 B of 10 B", "mk8 › ctgp-dx 1.5 KiB of 4.0 KiB"]
        );
        drop(sink);
        drop(progress);
        drop(tree);
        assert!(tracker.snapshot().is_empty());
    }
}
