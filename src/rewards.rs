//! Reads the choices on the relic reward screen from game memory.
//!
//! EE.log says when the reward screen opens ("Relic rewards initialized"),
//! when the choices arrive ("Got rewards") and when it closes. It never names
//! the choices. The game writes each choice's English name into a reused UI
//! text buffer that still holds the rest of its HTML template:
//!
//! ```text
//! Braton Prime Barrel\0ont face="Roboto Condensed" size="19" ...>NAME</font></p>
//! ```
//!
//! The names appear between 1 and 5 seconds after "Got rewards". Buffers
//! left from earlier screens can still be in memory, so names already there
//! when the screen opened are dropped.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use memchr::memmem;

use crate::memory;

/// Every prime part name holds one of these, and so does Forma.
const ANCHORS: &[&str] = &["Prime ", "Forma Blueprint"];
const LONGEST_NAME: usize = 80;
/// Bytes after the name searched for the leftover template.
const TAIL: usize = 160;

const OPENED: &str = "ProjectionRewardChoice.lua: Relic rewards initialized";
const GOT: &str = "ProjectionRewardChoice.lua: Got rewards";
const CLOSED: &str = "ProjectionRewardChoice.lua: Relic reward screen shut down";
/// When to scan after "Got rewards". The screen stays up for 15 seconds.
const SCANS_AFTER_GOT: [Duration; 3] = [
    Duration::from_millis(2500),
    Duration::from_millis(5000),
    Duration::from_millis(8000),
];

/// One string in game memory that is the name of a relic reward.
pub struct Hit {
    pub addr: u64,
    /// As shown on screen, such as "2 X Forma Blueprint".
    pub text: String,
    /// The 16 bytes before the name.
    pub before: Vec<u8>,
    /// Up to `TAIL` bytes after the name's terminating NUL.
    pub after: Vec<u8>,
}

impl Hit {
    /// Whether the name sits in a reward card's text buffer.
    pub fn on_card(&self) -> bool {
        memmem::find(&self.after, b"Roboto Condensed").is_some()
            || memmem::find(&self.after, b"NAME</font>").is_some()
    }
}

/// "2 X Forma Blueprint" is how the screen shows a stack.
pub fn split_count(s: &str) -> (u64, &str) {
    match s.split_once(" X ") {
        Some((n, rest)) => match n.parse() {
            Ok(n) => (n, rest),
            Err(_) => (1, s),
        },
        None => (1, s),
    }
}

/// The NUL-terminated printable string around `at`, as (start, end).
fn string_around(buf: &[u8], at: usize) -> Option<(usize, usize)> {
    let printable = |c: u8| (0x20..0x7f).contains(&c);
    let mut start = at;
    while start > 0 && printable(buf[start - 1]) && at - start < LONGEST_NAME {
        start -= 1;
    }
    let mut end = at;
    while end < buf.len() && printable(buf[end]) && end - start < LONGEST_NAME {
        end += 1;
    }
    (end < buf.len() && buf[end] == 0).then_some((start, end))
}

/// Every string in the game's memory that is one of `names`, with or
/// without a count prefix. Takes about 3 seconds.
pub fn scan(pid: u32, names: &HashSet<String>) -> Result<Vec<Hit>> {
    let finders: Vec<_> = ANCHORS.iter().map(|a| memmem::Finder::new(a)).collect();
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    memory::for_each_chunk(pid, |base, chunk| {
        for f in &finders {
            for at in f.find_iter(chunk) {
                let Some((start, end)) = string_around(chunk, at) else { continue };
                let addr = base + start as u64;
                if !seen.insert(addr) {
                    continue;
                }
                let text = String::from_utf8_lossy(&chunk[start..end]).into_owned();
                if !names.contains(split_count(&text).1) {
                    continue;
                }
                hits.push(Hit {
                    addr,
                    text,
                    before: chunk[start.saturating_sub(16)..start].to_vec(),
                    after: chunk[end + 1..(end + 1 + TAIL).min(chunk.len())].to_vec(),
                });
            }
        }
    })?;
    Ok(hits)
}

/// EE.log of the running game, found through its Proton prefix.
pub fn ee_log_path(pid: u32) -> PathBuf {
    let tail = "pfx/drive_c/users/steamuser/AppData/Local/Warframe/EE.log";
    if let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) {
        for var in env.split(|&b| b == 0) {
            if let Some(v) = var.strip_prefix(b"STEAM_COMPAT_DATA_PATH=") {
                return PathBuf::from(String::from_utf8_lossy(v).into_owned()).join(tail);
            }
        }
    }
    dirs::data_dir()
        .unwrap_or_default()
        .join("Steam/steamapps/compatdata/230410")
        .join(tail)
}

/// Follows a log file from its current end, across truncation when the game
/// restarts.
pub struct LogTail {
    path: PathBuf,
    pos: u64,
    partial: String,
}

impl LogTail {
    pub fn new(path: PathBuf) -> Self {
        let pos = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            path,
            pos,
            partial: String::new(),
        }
    }

    /// Complete lines written since the last call.
    pub fn lines(&mut self) -> Vec<String> {
        let Ok(mut f) = File::open(&self.path) else { return Vec::new() };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.pos {
            self.pos = 0;
            self.partial.clear();
        }
        if len == self.pos || f.seek(SeekFrom::Start(self.pos)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if f.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        self.pos += buf.len() as u64;
        self.partial.push_str(&String::from_utf8_lossy(&buf));
        let complete = self.partial.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let lines = self.partial[..complete].lines().map(str::to_owned).collect();
        self.partial.drain(..complete);
        lines
    }
}

pub enum Event {
    /// The reward screen opened; the choices are not known yet.
    Opened,
    /// The choices found so far, as shown on screen ("2 X Forma Blueprint").
    Choices(Vec<String>),
    /// The last scan ran and found nothing.
    NotFound,
    Closed,
}

/// Watches the game for relic reward screens on a background thread.
/// `names` holds the English names of every relic reward.
pub fn watch(names: HashSet<String>, send: impl Fn(Event) + Send + 'static) {
    std::thread::spawn(move || {
        let mut game: Option<(u32, LogTail)> = None;
        // Cards already in memory when the screen opened.
        let mut stale: HashSet<(u64, String)> = HashSet::new();
        let mut found: HashMap<u64, String> = HashMap::new();
        let mut scans: Vec<Instant> = Vec::new();
        loop {
            let pid = memory::find_game_pid();
            if pid != game.as_ref().map(|g| g.0) {
                game = pid.map(|p| (p, LogTail::new(ee_log_path(p))));
                scans.clear();
            }
            let Some((pid, log)) = &mut game else {
                std::thread::sleep(Duration::from_secs(3));
                continue;
            };
            let pid = *pid;

            for line in log.lines() {
                if line.contains(OPENED) {
                    send(Event::Opened);
                    found.clear();
                    scans.clear();
                    stale = scan(pid, &names)
                        .map(|hits| {
                            hits.into_iter()
                                .filter(Hit::on_card)
                                .map(|h| (h.addr, h.text))
                                .collect()
                        })
                        .unwrap_or_default();
                } else if line.contains(GOT) {
                    let now = Instant::now();
                    scans = SCANS_AFTER_GOT.iter().map(|d| now + *d).collect();
                } else if line.contains(CLOSED) {
                    scans.clear();
                    send(Event::Closed);
                }
            }

            if scans.first().is_some_and(|t| *t <= Instant::now()) {
                scans.remove(0);
                if let Ok(hits) = scan(pid, &names) {
                    for h in hits.into_iter().filter(Hit::on_card) {
                        if !stale.contains(&(h.addr, h.text.clone())) {
                            found.insert(h.addr, h.text);
                        }
                    }
                }
                if !found.is_empty() {
                    let mut by_addr: Vec<_> = found.iter().collect();
                    by_addr.sort();
                    send(Event::Choices(by_addr.into_iter().map(|(_, t)| t.clone()).collect()));
                } else if scans.is_empty() {
                    send(Event::NotFound);
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(split_count("2 X Forma Blueprint"), (2, "Forma Blueprint"));
        assert_eq!(split_count("Braton Prime Barrel"), (1, "Braton Prime Barrel"));
    }

    #[test]
    fn card_buffer() {
        // Bytes seen after "Braton Prime Barrel\0" on a reward screen.
        let card = Hit {
            addr: 0,
            text: "Braton Prime Barrel".into(),
            before: Vec::new(),
            after: br##"ont face="Roboto Condensed" size="19" color="#ffffff" letterSpacing="0.00" kerning="1">NAME</font></p>"##.to_vec(),
        };
        assert!(card.on_card());
        let other = Hit {
            after: b"\0REQUIRES |NAME|\0Landscape Overlay Map Fade".to_vec(),
            ..card
        };
        assert!(!other.on_card());
    }

    #[test]
    fn strings() {
        let buf = b"\x93\0\0\0Lex Prime Blueprint\0ont face";
        let at = memmem::find(buf, b"Prime ").unwrap();
        let (s, e) = string_around(buf, at).unwrap();
        assert_eq!(&buf[s..e], b"Lex Prime Blueprint");
    }
}
