//! Finds the running game's session credentials by reading its memory read-only.
//!
//! The game keeps its login response in memory. That JSON holds the account
//! id (`"id":"<24 hex>"`) and the session nonce (`"Nonce":<digits>`), which
//! together authorise `inventory.php`. Older builds also kept whole request
//! URLs (`accountId=<id>&nonce=<digits>`), so both forms are searched.

use std::fs::File;
use std::os::unix::fs::FileExt;

use anyhow::{Context, Result, bail};
use memchr::memmem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub account_id: String,
    pub nonce: String,
}

impl Credentials {
    pub fn query(&self) -> String {
        format!("?accountId={}&nonce={}", self.account_id, self.nonce)
    }
}

/// Under Proton the kernel truncates the process name to 15 bytes.
const PROCESS_NAMES: &[&str] = &["Warframe.x64.exe", "Warframe.x64.ex"];

pub fn find_game_pid() -> Option<u32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        if PROCESS_NAMES.contains(&comm.trim_end()) {
            return Some(pid);
        }
    }
    None
}

struct Region {
    start: u64,
    end: u64,
}

fn readable_regions(pid: u32) -> Result<Vec<Region>> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .with_context(|| format!("read /proc/{pid}/maps"))?;
    let mut out = Vec::new();
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let (Some(range), Some(perms)) = (parts.next(), parts.next()) else {
            continue;
        };
        // Skip unreadable regions and mapped files (DLLs, fonts, pak files):
        // the login response lives in anonymous heap memory.
        if !perms.starts_with('r') || parts.nth(3).is_some_and(|p| p.starts_with('/')) {
            continue;
        }
        let Some((a, b)) = range.split_once('-') else { continue };
        let (Ok(start), Ok(end)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16))
        else {
            continue;
        };
        out.push(Region { start, end });
    }
    Ok(out)
}

fn is_hex(b: &[u8]) -> bool {
    b.iter().all(|c| c.is_ascii_hexdigit())
}

fn digits_at(buf: &[u8], at: usize) -> Option<String> {
    let rest = buf.get(at..)?;
    let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    (n > 0).then(|| String::from_utf8_lossy(&rest[..n]).into_owned())
}

/// `"Nonce":<digits>` with `"id":"<24 hex>"` somewhere within the same login JSON.
fn scan_login_json(buf: &[u8], out: &mut Vec<Credentials>) {
    const WINDOW: usize = 16 * 1024;
    for hit in memmem::find_iter(buf, b"\"Nonce\":") {
        let Some(nonce) = digits_at(buf, hit + 8) else { continue };
        let lo = hit.saturating_sub(WINDOW);
        let hi = (hit + WINDOW).min(buf.len());
        let window = &buf[lo..hi];
        for id_at in memmem::find_iter(window, b"\"id\":\"") {
            let id = &window[id_at + 6..];
            if id.len() > 24 && id[24] == b'"' && is_hex(&id[..24]) {
                out.push(Credentials {
                    account_id: String::from_utf8_lossy(&id[..24]).into_owned(),
                    nonce: nonce.clone(),
                });
                break;
            }
        }
    }
}

/// `accountId=<24 hex>&nonce=<digits>` as found in request URLs.
fn scan_query_strings(buf: &[u8], out: &mut Vec<Credentials>) {
    for hit in memmem::find_iter(buf, b"accountId=") {
        let id = &buf[hit + 10..];
        if id.len() < 24 + 7 || !is_hex(&id[..24]) || &id[24..31] != b"&nonce=" {
            continue;
        }
        if let Some(nonce) = digits_at(id, 31) {
            out.push(Credentials {
                account_id: String::from_utf8_lossy(&id[..24]).into_owned(),
                nonce,
            });
        }
    }
}

/// Chunks overlap by this many bytes so a match on a boundary is not lost.
/// A match that starts inside the overlap is seen twice.
pub const OVERLAP: u64 = 32 * 1024;

/// Calls `f(address, bytes)` for the anonymous memory of the process, in
/// fixed chunks so a 6 GB address space never sits in RAM at once.
pub fn for_each_chunk(pid: u32, mut f: impl FnMut(u64, &[u8])) -> Result<()> {
    let mem = File::open(format!("/proc/{pid}/mem")).with_context(|| {
        format!("cannot open /proc/{pid}/mem (see README: ptrace permissions)")
    })?;
    const CHUNK: u64 = 32 << 20;
    let mut buf = vec![0u8; (CHUNK + OVERLAP) as usize];
    for region in readable_regions(pid)? {
        let mut pos = region.start;
        while pos < region.end {
            let len = (region.end - pos).min(CHUNK + OVERLAP) as usize;
            if let Ok(n) = mem.read_at(&mut buf[..len], pos) {
                f(pos, &buf[..n]);
            }
            pos += CHUNK;
        }
    }
    Ok(())
}

/// Returns candidate credentials, the most frequently seen first.
pub fn scan(pid: u32) -> Result<Vec<Credentials>> {
    let mut found = Vec::new();
    for_each_chunk(pid, |_, chunk| {
        scan_login_json(chunk, &mut found);
        scan_query_strings(chunk, &mut found);
    })?;

    if found.is_empty() {
        bail!("no session found in game memory; log in fully, then try again");
    }
    let mut counted: Vec<(Credentials, usize)> = Vec::new();
    for c in found {
        match counted.iter_mut().find(|(k, _)| *k == c) {
            Some((_, n)) => *n += 1,
            None => counted.push((c, 1)),
        }
    }
    counted.sort_by_key(|c| std::cmp::Reverse(c.1));
    Ok(counted.into_iter().map(|(c, _)| c).collect())
}
