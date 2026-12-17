//! Reads the choices on the relic reward screen from game memory.
//!
//! EE.log says when the reward screen opens ("Relic rewards initialized"),
//! when the choices arrive ("Got rewards") and when it closes. It never names
//! the other players' choices. The game writes each choice's English name into
//! a reused UI text buffer that still holds the rest of its HTML template:
//!
//! ```text
//! Braton Prime Barrel\0ont face="Roboto Condensed" size="19" ...>NAME</font></p>
//! ```
//!
//! Because Warframe buffers EE.log while paused on the reward screen,
//! "Got rewards" often does not flush to disk for 10+ seconds even though the
//! choices appear in memory within ~1–2 seconds of "Relic rewards initialized".
//! Scanning therefore starts right after the screen opens (with a fallback
//! timer from the 5-second endless pause countdown), while stale buffers from
//! earlier screens are snapshotted *before* the reward screen opens so live
//! choices are never mistaken for stale ones.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ahash::{AHashMap, AHashSet};
use anyhow::Result;
use memchr::memmem;

use crate::memory;

/// Every prime part name holds one of these, and so does Forma (used by `scan` / `--probe`).
const ANCHORS: &[&str] = &["Prime ", "Forma Blueprint"];
/// Leftover template suffix present in every reward card buffer.
const CARD_TAG: &[u8] = b"NAME</font>";
const LONGEST_NAME: usize = 80;
/// Bytes between the item name's terminating NUL and the leftover template tag.
const TAIL: usize = 160;

/// 10/10 reactant collected: safe time to refresh stale cards before rewards open.
const REACTANT_DONE: &str = "DVRCAftermathLotus";
/// 5-second pause countdown before an endless fissure reward screen opens.
const COUNTDOWN_PAUSE: &str = "ProjectionsCountdown.lua: Initialize timer true";
/// 5-second unpause countdown after picking the next relic; triggers a dummy
/// "Relic rewards initialized" that is NOT a reward screen.
const COUNTDOWN_RESUME: &str = "ProjectionsCountdown.lua: Initialize timer false";
const OPENED: &str = "ProjectionRewardChoice.lua: Relic rewards initialized";
const GOT: &str = "ProjectionRewardChoice.lua: Got rewards";
const FORCE_CLOSED: &str = "ProjectionRewardChoice.lua: Reward choice force closed";
const CLOSED: &str = "ProjectionRewardChoice.lua: Relic reward screen shut down";
/// Next-relic selection UI in endless fissures; reuses the same card template
/// for the hovered relic's 6 drop entries.
const RELIC_PICKER: &str = "ThemedProjectionManager.lua: PopulateInventoryGrid";

/// Fallback delay after `COUNTDOWN_PAUSE` in case `OPENED` is stuck in EE.log's buffer.
const PAUSE_COUNTDOWN_FALLBACK: Duration = Duration::from_millis(5300);
/// When to scan after the reward screen opens. Rewards usually appear within
/// 0.6–1.8s; stopping by 7s keeps scans well clear of the 15s close / next-relic UI.
const SCANS_AFTER_OPEN: [Duration; 4] = [
    Duration::from_millis(1100),
    Duration::from_millis(2500),
    Duration::from_millis(4500),
    Duration::from_millis(7000),
];
/// Never scan past this point after opening, to avoid picking up the next-relic UI.
const MAX_SCAN_WINDOW: Duration = Duration::from_secs(11);
/// Delay after a non-endless screen closes before refreshing stale cards.
const POST_CLOSE_STALE_DELAY: Duration = Duration::from_millis(2000);
/// Delay after the unpause countdown finishes before refreshing stale cards.
const POST_FORCE_CLOSE_STALE_DELAY: Duration = Duration::from_millis(500);
/// Maximum number of reward choices in a full 4-player squad.
const MAX_REWARD_SLOTS: usize = 4;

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
#[inline]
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
/// without a count prefix. Runs in parallel across CPU cores.
pub fn scan(pid: u32, names: &HashSet<String>) -> Result<Vec<Hit>> {
    let fast_names: AHashSet<&str> = names.iter().map(String::as_str).collect();
    let finders: Vec<_> = ANCHORS.iter().map(|a| memmem::Finder::new(a)).collect();
    let raw_hits = memory::scan_chunks_parallel(pid, |base, chunk, out| {
        for f in &finders {
            for at in f.find_iter(chunk) {
                let Some((start, end)) = string_around(chunk, at) else {
                    continue;
                };
                // `string_around` verified all bytes are ASCII 0x20..0x7f -> valid UTF-8.
                let Ok(text_str) = std::str::from_utf8(&chunk[start..end]) else {
                    continue;
                };
                if !fast_names.contains(split_count(text_str).1) {
                    continue;
                }
                let addr = base + start as u64;
                out.push(Hit {
                    addr,
                    text: text_str.to_owned(),
                    before: chunk[start.saturating_sub(16)..start].to_vec(),
                    after: chunk[end + 1..(end + 1 + TAIL).min(chunk.len())].to_vec(),
                });
            }
        }
    })?;
    let mut seen = AHashSet::with_capacity(raw_hits.len());
    let hits = raw_hits
        .into_iter()
        .filter(|h| seen.insert(h.addr))
        .collect();
    Ok(hits)
}

/// Extracts the NUL-terminated reward name immediately preceding the leftover
/// HTML template ending at `tag_pos` (`NAME</font>`).
#[inline]
fn card_name_before_tag(buf: &[u8], tag_pos: usize) -> Option<(usize, usize)> {
    // Template always ends with `...>NAME</font>`.
    if tag_pos < 2 || buf[tag_pos - 1] != b'>' {
        return None;
    }
    let template_byte = |c: u8| (0x20..0x7f).contains(&c) || matches!(c, b'\t' | b'\n' | b'\r');
    let lo = tag_pos.saturating_sub(TAIL);
    let mut i = tag_pos;
    while i > lo && template_byte(buf[i - 1]) {
        i -= 1;
    }
    if i == lo || buf[i - 1] != 0 {
        return None;
    }
    let nul = i - 1;
    // Require a non-empty template tail between the NUL and `NAME</font>`.
    if tag_pos - (nul + 1) < 2 {
        return None;
    }
    let printable = |c: u8| (0x20..0x7f).contains(&c);
    let mut start = nul;
    while start > 0 && printable(buf[start - 1]) && nul - start < LONGEST_NAME {
        start -= 1;
    }
    (start < nul).then_some((start, nul))
}

/// Fast parallel scan returning only `(addr, text)` of reward-card hits.
/// Scans for the single leftover `NAME</font>` template tag in one pass, which
/// is twice as fast as searching name anchors and also matches long names or
/// non-Prime rewards (e.g. Requiem relics).
pub fn scan_cards(pid: u32, names: &AHashSet<String>) -> Result<Vec<(u64, String)>> {
    let name_tag = memmem::Finder::new(CARD_TAG);

    let raw_hits = memory::scan_chunks_parallel(pid, |base, chunk, out| {
        for tag_pos in name_tag.find_iter(chunk) {
            let Some((start, end)) = card_name_before_tag(chunk, tag_pos) else {
                continue;
            };
            // `card_name_before_tag` verified all bytes are ASCII 0x20..0x7f -> valid UTF-8.
            let Ok(text_str) = std::str::from_utf8(&chunk[start..end]) else {
                continue;
            };
            if !names.contains(split_count(text_str).1) {
                continue;
            }
            out.push((base + start as u64, text_str.to_owned()));
        }
    })?;
    let mut seen = AHashSet::with_capacity(raw_hits.len());
    Ok(raw_hits
        .into_iter()
        .filter(|(addr, _)| seen.insert(*addr))
        .collect())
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
    buf: Vec<u8>,
}

impl LogTail {
    pub fn new(path: PathBuf) -> Self {
        let pos = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            path,
            pos,
            partial: String::new(),
            buf: Vec::new(),
        }
    }

    /// Complete lines written since the last call.
    pub fn lines(&mut self) -> Vec<String> {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return Vec::new();
        };
        let len = meta.len();
        if len == self.pos {
            return Vec::new();
        }
        if len < self.pos {
            self.pos = 0;
            self.partial.clear();
        }
        let Ok(mut f) = File::open(&self.path) else {
            return Vec::new();
        };
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return Vec::new();
        }
        self.buf.clear();
        if f.read_to_end(&mut self.buf).is_err() {
            return Vec::new();
        }
        self.pos += self.buf.len() as u64;
        self.partial.push_str(&String::from_utf8_lossy(&self.buf));
        let complete = self.partial.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let lines = self.partial[..complete].lines().map(str::to_owned).collect();
        self.partial.drain(..complete);
        lines
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// The reward screen opened; the choices are not known yet.
    Opened,
    /// The choices found so far, as shown on screen ("2 X Forma Blueprint").
    Choices(Vec<String>),
    /// The last scan ran and found nothing.
    NotFound,
    Closed,
}

#[derive(Default)]
struct Watcher {
    active: bool,
    opened_from_log: bool,
    opened_at: Option<Instant>,
    ignore_next_init: bool,
    in_relic_picker: bool,
    pending_open: Option<Instant>,
    pending_stale: Option<Instant>,
    /// Cards already in memory *before* the reward screen opened.
    stale: AHashSet<(u64, String)>,
    found: AHashMap<u64, String>,
    last_found_count: usize,
    scans: Vec<Instant>,
}

impl Watcher {
    fn reset(&mut self, emit: &mut impl FnMut(Event)) {
        if self.active {
            emit(Event::Closed);
        }
        *self = Self::default();
    }

    fn set_stale(&mut self, hits: Vec<(u64, String)>) {
        self.stale = hits.into_iter().collect();
    }

    fn open(&mut self, now: Instant, from_log: bool, emit: &mut impl FnMut(Event)) {
        self.active = true;
        self.opened_from_log = from_log;
        self.opened_at = Some(now);
        self.pending_open = None;
        self.pending_stale = None;
        self.in_relic_picker = false;
        self.found.clear();
        self.last_found_count = 0;
        self.scans = SCANS_AFTER_OPEN.iter().map(|d| now + *d).collect();
        emit(Event::Opened);
    }

    /// Processes a batch of EE.log lines. Returns `true` if the caller should
    /// refresh `stale` now (always safe: only requested while not on a reward screen).
    fn on_lines<S: AsRef<str>>(
        &mut self,
        lines: &[S],
        now: Instant,
        emit: &mut impl FnMut(Event),
    ) -> bool {
        let mut want_stale = false;
        for line in lines {
            let line = line.as_ref();
            if line.contains(COUNTDOWN_PAUSE) {
                self.ignore_next_init = false;
                self.in_relic_picker = false;
                if !self.active {
                    want_stale = true;
                    self.pending_stale = None;
                    self.pending_open = Some(now + PAUSE_COUNTDOWN_FALLBACK);
                }
            } else if line.contains(COUNTDOWN_RESUME) {
                self.ignore_next_init = true;
                self.pending_open = None;
            } else if line.contains(OPENED) {
                if self.ignore_next_init {
                    self.ignore_next_init = false;
                } else if !self.active {
                    self.open(now, true, emit);
                } else {
                    self.opened_from_log = true;
                }
            } else if line.contains(GOT) {
                let within_window = self
                    .opened_at
                    .is_some_and(|t| now.saturating_duration_since(t) < MAX_SCAN_WINDOW);
                if self.active && self.found.is_empty() && within_window && !self.in_relic_picker {
                    // Rewards are definitely in memory now: pull the next scan forward.
                    let soon = now + Duration::from_millis(150);
                    if self.scans.first().is_none_or(|t| *t > soon) {
                        self.scans.insert(0, soon);
                    }
                }
            } else if line.contains(FORCE_CLOSED) {
                self.pending_open = None;
                self.in_relic_picker = false;
                if !self.active {
                    self.pending_stale = Some(now + POST_FORCE_CLOSE_STALE_DELAY);
                }
            } else if line.contains(CLOSED) {
                self.pending_open = None;
                self.ignore_next_init = false;
                if self.active {
                    self.active = false;
                    self.opened_from_log = false;
                    self.opened_at = None;
                    self.scans.clear();
                    emit(Event::Closed);
                    self.pending_stale = Some(now + POST_CLOSE_STALE_DELAY);
                }
            } else if line.contains(RELIC_PICKER) {
                self.in_relic_picker = true;
                self.pending_stale = None;
                if self.active {
                    // The reward screen is definitely over once the next-relic UI opens.
                    self.active = false;
                    self.opened_from_log = false;
                    self.opened_at = None;
                    self.scans.clear();
                    emit(Event::Closed);
                }
            } else if line.contains(REACTANT_DONE)
                && !self.active
                && self.pending_open.is_none()
                && !self.in_relic_picker
            {
                want_stale = true;
            }
        }
        want_stale && !self.active && !self.in_relic_picker
    }

    /// Advances scheduled timers. Returns `(should_refresh_stale, should_scan_rewards)`.
    fn poll_timers(&mut self, now: Instant, emit: &mut impl FnMut(Event)) -> (bool, bool) {
        if !self.active && self.pending_open.is_some_and(|t| t <= now) {
            self.open(now, false, emit);
        }
        let refresh_stale = if !self.active
            && self.pending_open.is_none()
            && !self.in_relic_picker
            && self.pending_stale.is_some_and(|t| t <= now)
        {
            self.pending_stale = None;
            true
        } else {
            false
        };
        let scan_now = if self.active && self.scans.first().is_some_and(|t| *t <= now) {
            self.scans.remove(0);
            if self
                .opened_at
                .is_some_and(|t| now.saturating_duration_since(t) >= MAX_SCAN_WINDOW)
            {
                self.scans.clear();
                false
            } else {
                true
            }
        } else {
            false
        };
        (refresh_stale, scan_now)
    }

    fn on_scan_results(&mut self, hits: Option<Vec<(u64, String)>>, emit: &mut impl FnMut(Event)) {
        if !self.active {
            return;
        }
        if let Some(hits) = hits {
            for (addr, text) in hits {
                if !self.stale.contains(&(addr, text.clone())) {
                    self.found.insert(addr, text);
                }
            }
        }
        if !self.found.is_empty() {
            let count = self.found.len();
            if count != self.last_found_count {
                let mut by_addr: Vec<_> = self.found.iter().collect();
                by_addr.sort_unstable();
                emit(Event::Choices(
                    by_addr.into_iter().map(|(_, t)| t.clone()).collect(),
                ));
            }
            if count >= MAX_REWARD_SLOTS || (self.last_found_count > 0 && count == self.last_found_count) {
                self.scans.clear();
            }
            self.last_found_count = count;
        } else if self.scans.is_empty() {
            if self.opened_from_log {
                emit(Event::NotFound);
            } else {
                // Fallback timer fired without a real reward screen opening.
                self.active = false;
                self.opened_at = None;
                emit(Event::Closed);
            }
        }
    }
}

/// Watches the game for relic reward screens and completed trades on a single
/// background thread sharing one `EE.log` tail.
/// `names` holds the English names of every relic reward.
pub fn watch(
    names: HashSet<String>,
    mut send: impl FnMut(Event) + Send + 'static,
    mut on_trade: impl FnMut(crate::trades::Trade) + Send + 'static,
) {
    let names: AHashSet<String> = names.into_iter().collect();
    std::thread::spawn(move || {
        let mut game: Option<(u32, LogTail)> = None;
        let mut watcher = Watcher::default();
        let mut trade_parser = crate::trades::Parser::default();
        loop {
            // Fast 1-syscall check when we already have a PID, instead of
            // scanning all of /proc every 150ms.
            let alive = game.as_ref().is_some_and(|(p, _)| memory::is_game_pid(*p));
            if !alive {
                watcher.reset(&mut send);
                trade_parser.reset();
                let pid = memory::find_game_pid();
                game = pid.map(|p| {
                    if let Ok(hits) = scan_cards(p, &names) {
                        watcher.set_stale(hits);
                    }
                    (p, LogTail::new(ee_log_path(p)))
                });
            }
            let Some((pid, log)) = &mut game else {
                std::thread::sleep(Duration::from_secs(3));
                continue;
            };
            let pid = *pid;

            let lines = log.lines();
            for trade in trade_parser.on_lines(&lines) {
                on_trade(trade);
            }
            let now = Instant::now();
            let want_stale_from_log = watcher.on_lines(&lines, now, &mut send);
            let (want_stale_from_timer, scan_now) = watcher.poll_timers(now, &mut send);

            if (want_stale_from_log || want_stale_from_timer)
                && let Ok(hits) = scan_cards(pid, &names)
            {
                watcher.set_stale(hits);
            }
            if scan_now {
                let hits = scan_cards(pid, &names).ok();
                watcher.on_scan_results(hits, &mut send);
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

    #[test]
    fn extract_card_from_name_tag() {
        let cases: &[(&[u8], &str)] = &[
            (
                b"\x93\0\0\0Braton Prime Barrel\0ont face=\"Roboto Condensed\" size=\"19\" color=\"#ffffff\" letterSpacing=\"0.00\" kerning=\"1\">NAME</font></p>",
                "Braton Prime Barrel",
            ),
            (
                b"\x93\0\0\0Wukong Prime Neuroptics Blueprint\0to Condensed\" size=\"19\" color=\"#ffffff\" letterSpacing=\"0.00\" kerning=\"1\">NAME</font></p>",
                "Wukong Prime Neuroptics Blueprint",
            ),
            (
                b"\x93\0\0\02 X Forma Blueprint\0ont face=\"Roboto Condensed\" size=\"19\" color=\"#ffffff\" letterSpacing=\"0.00\" kerning=\"1\">NAME</font></p>",
                "2 X Forma Blueprint",
            ),
            (
                b"\x93\0\0\0Fass\0ign=\"center\"><font face=\"Roboto Condensed\" size=\"19\" color=\"#ffffff\" letterSpacing=\"0.00\" kerning=\"1\">NAME</font></p>",
                "Fass",
            ),
        ];
        for (buf, expected) in cases {
            let tag_pos = memmem::find(buf, CARD_TAG).unwrap();
            let (s, e) = card_name_before_tag(buf, tag_pos).unwrap();
            assert_eq!(&buf[s..e], expected.as_bytes());
        }

        // Unwritten template without a NUL before the tag should not match a name.
        let template = b"\0<p align=\"center\"><font face=\"Roboto Condensed\" size=\"19\" color=\"#ffffff\" letterSpacing=\"0.00\" kerning=\"1\">NAME</font></p>";
        let tag_pos = memmem::find(template, CARD_TAG).unwrap();
        assert!(card_name_before_tag(template, tag_pos).is_none());
    }

    #[test]
    fn endless_fissure_with_buffered_got_rewards() {
        let mut w = Watcher::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        // Leaked card from an earlier round.
        let stale_card = (0x41ce6680, "Soma Prime Barrel".to_string());
        w.set_stale(vec![stale_card.clone()]);

        // 5-second pause countdown before reward screen: requests stale refresh.
        let want_stale = w.on_lines(
            &["2141.699 Script [Info]: ProjectionsCountdown.lua: Initialize timer true\t5"],
            t0,
            &mut |e| events.push(e),
        );
        assert!(want_stale);
        w.set_stale(vec![stale_card.clone()]);

        // 5 seconds later: reward screen opens.
        let t_open = t0 + Duration::from_secs(5);
        let want_stale = w.on_lines(
            &["2146.737 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized"],
            t_open,
            &mut |e| events.push(e),
        );
        assert!(!want_stale);
        assert_eq!(events, vec![Event::Opened]);

        // 1.1s after open: scan runs BEFORE "Got rewards" ever flushes to EE.log!
        let t_scan = t_open + Duration::from_millis(1100);
        let (refresh_stale, scan_now) = w.poll_timers(t_scan, &mut |e| events.push(e));
        assert!(!refresh_stale);
        assert!(scan_now);
        w.on_scan_results(
            Some(vec![
                stale_card.clone(),
                (0x67b0a020, "Gyre Prime Systems Blueprint".into()),
                (0x6a128430, "Mesa Prime Systems Blueprint".into()),
                (0x6a48da40, "Akjagara Prime Receiver".into()),
                (0x6fa2d0d0, "Forma Blueprint".into()),
            ]),
            &mut |e| events.push(e),
        );
        assert_eq!(
            events,
            vec![
                Event::Opened,
                Event::Choices(vec![
                    "Gyre Prime Systems Blueprint".into(),
                    "Mesa Prime Systems Blueprint".into(),
                    "Akjagara Prime Receiver".into(),
                    "Forma Blueprint".into(),
                ]),
            ]
        );
        assert!(w.scans.is_empty(), "should stop scanning once 4 cards are found");

        // 11 seconds later: buffered "Got rewards" finally flushes -> must be ignored.
        let t_late_got = t_open + Duration::from_secs(11);
        w.on_lines(
            &["2147.680 Script [Info]: ProjectionRewardChoice.lua: Got rewards"],
            t_late_got,
            &mut |e| events.push(e),
        );
        assert!(w.scans.is_empty());

        // Screen shuts down and next-relic picker opens -> banner closes, no stale capture of picker.
        let t_close = t_open + Duration::from_secs(16);
        w.on_lines(
            &[
                "2162.658 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
                "2162.741 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
            ],
            t_close,
            &mut |e| events.push(e),
        );
        assert_eq!(events.last(), Some(&Event::Closed));
        assert!(w.pending_stale.is_none());

        // 5-second unpause countdown logs a phantom "Relic rewards initialized" -> must be ignored.
        let t_resume = t_close + Duration::from_secs(12);
        w.on_lines(
            &[
                "2174.571 Script [Info]: ProjectionsCountdown.lua: Initialize timer false\t5",
                "2174.583 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized",
            ],
            t_resume,
            &mut |e| events.push(e),
        );
        assert!(!w.active);
        assert_eq!(events.len(), 3, "phantom initialized must not emit Opened");

        // Unpause countdown ends -> schedules clean stale refresh.
        let t_force = t_resume + Duration::from_secs(5);
        w.on_lines(
            &[
                "2179.589 Script [Info]: ProjectionRewardChoice.lua: Reward choice force closed",
                "2179.589 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
            ],
            t_force,
            &mut |e| events.push(e),
        );
        let (refresh_stale, scan_now) =
            w.poll_timers(t_force + Duration::from_millis(600), &mut |e| events.push(e));
        assert!(refresh_stale);
        assert!(!scan_now);
    }

    #[test]
    fn fallback_timer_opens_when_initialized_is_buffered() {
        let mut w = Watcher::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        w.on_lines(
            &["2141.699 Script [Info]: ProjectionsCountdown.lua: Initialize timer true\t5"],
            t0,
            &mut |e| events.push(e),
        );

        // Even if "Relic rewards initialized" never flushes, fallback opens at +5.3s.
        let t_fallback = t0 + PAUSE_COUNTDOWN_FALLBACK;
        w.poll_timers(t_fallback, &mut |e| events.push(e));
        assert_eq!(events, vec![Event::Opened]);

        // Late flush of "Relic rewards initialized" does not duplicate Opened or clear choices.
        w.on_lines(
            &["2146.737 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized"],
            t_fallback + Duration::from_millis(500),
            &mut |e| events.push(e),
        );
        assert_eq!(events, vec![Event::Opened]);
    }

    #[test]
    fn solo_and_non_endless_fissure() {
        let mut w = Watcher::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        // 10 reactant collected -> refreshes stale before extraction.
        let want_stale = w.on_lines(
            &["1789.577 Sys [Info]: TRANSMISSION: Received Transmission: /Lotus/Sounds/Dialog/VoidRelics/DVRCAftermathLotus"],
            t0,
            &mut |e| events.push(e),
        );
        assert!(want_stale);

        let t_open = t0 + Duration::from_secs(20);
        w.on_lines(
            &["1809.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized"],
            t_open,
            &mut |e| events.push(e),
        );
        assert_eq!(events, vec![Event::Opened]);

        // Scan 1 finds 1 card (solo player) -> emits immediately.
        let (_, scan1) = w.poll_timers(t_open + Duration::from_millis(1100), &mut |e| events.push(e));
        assert!(scan1);
        w.on_scan_results(Some(vec![(0x1000, "Forma Blueprint".into())]), &mut |e| events.push(e));
        assert_eq!(events, vec![Event::Opened, Event::Choices(vec!["Forma Blueprint".into()])]);

        // Scan 2 sees the same 1 card -> stabilizes without duplicate emit and stops scanning.
        let (_, scan2) = w.poll_timers(t_open + Duration::from_millis(2500), &mut |e| events.push(e));
        assert!(scan2);
        w.on_scan_results(Some(vec![(0x1000, "Forma Blueprint".into())]), &mut |e| events.push(e));
        assert_eq!(events.len(), 2);
        assert!(w.scans.is_empty());

        // Non-endless closes without ThemedProjectionManager -> refreshes stale 2s later.
        let t_close = t_open + Duration::from_secs(15);
        w.on_lines(
            &["1824.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down"],
            t_close,
            &mut |e| events.push(e),
        );
        assert_eq!(events.last(), Some(&Event::Closed));
        let (refresh_stale, _) = w.poll_timers(t_close + POST_CLOSE_STALE_DELAY, &mut |e| events.push(e));
        assert!(refresh_stale);
    }
}
