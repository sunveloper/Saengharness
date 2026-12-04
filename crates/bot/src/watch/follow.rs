//! Reading a file the child is still writing, and the restart-recovery watch built on it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::{Limits, Trip, Watch};

/// Bytes read per poll; the rest is read on the next one.
pub const READ_MAX_BYTES: u64 = 8_000_000;
/// How often recovery polls a child that outlived a bot restart.
pub const RECOVERY_POLL: Duration = Duration::from_secs(5);

/// The new text of a file. A UTF-8 character split across two reads is joined; invalid bytes
/// become U+FFFD; a missing file reads as nothing.
pub struct FileFollower {
    path: Option<PathBuf>,
    offset: u64,
    /// An incomplete UTF-8 sequence from the last read.
    pending: Vec<u8>,
}

impl FileFollower {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            offset: 0,
            pending: Vec::new(),
        }
    }

    pub fn read(&mut self) -> String {
        let Some(path) = &self.path else {
            return String::new();
        };
        let data = match read_from(path, self.offset) {
            Ok(data) => data,
            Err(e) => {
                // Missing = the child has not written yet; anything else is retried next poll.
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::debug!(path = %path.display(), error = %e, "watch: follow read failed");
                }
                return String::new();
            }
        };
        self.offset += data.len() as u64;
        self.pending.extend_from_slice(&data);
        decode(&mut self.pending)
    }
}

fn read_from(path: &Path, offset: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::new();
    file.take(READ_MAX_BYTES).read_to_end(&mut data)?;
    Ok(data)
}

/// Decode `buf` with replacement, leaving a trailing incomplete sequence in it.
fn decode(buf: &mut Vec<u8>) -> String {
    let mut out = String::new();
    let mut rest: &[u8] = buf;
    loop {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                out.push_str(text);
                rest = &[];
                break;
            }
            Err(err) => {
                let (good, bad) = rest.split_at(err.valid_up_to());
                // silent-ok: valid_up_to prefix is valid UTF-8 by construction
                out.push_str(std::str::from_utf8(good).unwrap_or_default());
                match err.error_len() {
                    Some(n) => {
                        out.push('\u{fffd}');
                        rest = &bad[n..];
                    }
                    None => {
                        rest = bad;
                        break;
                    }
                }
            }
        }
    }
    *buf = rest.to_vec();
    out
}

/// A watch rebuilt after a bot restart for a child that is still running: the clock starts
/// at the job's `started_at`, and the text already in the output file counts as progress at
/// the file's mtime. Poll every [`RECOVERY_POLL`] while the pid lives; a trip means kill and
/// log `{trip_reason} (recovered job {id})`.
pub struct Recovery {
    watch: Watch,
    follower: FileFollower,
    stamp: Option<f64>,
}

impl Recovery {
    /// `started_at` None = `now` (a marker without a start time).
    pub fn new(
        limits: Limits,
        started_at: Option<f64>,
        output_file: Option<PathBuf>,
        now: f64,
    ) -> Self {
        let stamp = output_file.as_deref().and_then(mtime);
        tracing::info!(
            path = %output_file.as_deref().map(|p| p.display().to_string()).unwrap_or_default(),
            started_at = started_at.unwrap_or(now),
            has_output = stamp.is_some(),
            "watch: recovery started"
        );
        Self {
            watch: Watch::new(limits, started_at.unwrap_or(now)),
            follower: FileFollower::new(output_file),
            stamp,
        }
    }

    pub fn poll(&mut self, now: f64) -> Option<Trip> {
        let text = self.follower.read();
        let at = self.stamp.take().unwrap_or(now);
        self.watch.feed(&text, at);
        let trip = self.watch.check(now);
        if let Some(t) = &trip {
            tracing::info!(
                condition = t.condition.as_str(),
                ms = (t.held_s * 1000.0) as u64,
                limit_s = t.limit_s,
                "watch: recovery trip"
            );
        }
        trip
    }
}

fn mtime(path: &Path) -> Option<f64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?; // silent-ok: missing file or pre-epoch mtime means no mtime, caller treats None as unknown
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs_f64()) // silent-ok: pre-epoch mtime means no mtime, caller treats None as unknown
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decode_keeps_an_incomplete_tail_and_replaces_bad_bytes() {
        let mut buf = vec![b'a', 0xff, b'b', 0xe0, 0xb8];
        assert_eq!(decode(&mut buf), "a\u{fffd}b");
        assert_eq!(buf, vec![0xe0, 0xb8]);
        buf.push(0x81);
        assert_eq!(decode(&mut buf), "ก");
        assert!(buf.is_empty());
    }
}
