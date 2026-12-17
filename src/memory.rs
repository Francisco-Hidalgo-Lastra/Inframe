//! Finds the running game's session credentials by reading its memory read-only.
//!
//! The game keeps its login response in memory. That JSON holds the account
//! id (`"id":"<24 hex>"`) and the session nonce (`"Nonce":<digits>`), which
//! together authorise `inventory.php`. Older builds also kept whole request
//! URLs (`accountId=<id>&nonce=<digits>`), so both forms are searched.

use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicUsize, Ordering};

use ahash::AHashMap;
use anyhow::{Context, Result, bail};
use memchr::memmem;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
const PROCESS_NAMES: &[&[u8]] = &[b"Warframe.x64.exe", b"Warframe.x64.ex"];

fn comm_matches(pid: u32) -> bool {
    let mut path = [0u8; 32];
    let path_str = {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(&mut path[..]);
        if write!(cursor, "/proc/{pid}/comm").is_err() {
            return false;
        }
        let len = cursor.position() as usize;
        std::str::from_utf8(&path[..len]).unwrap_or("")
    };
    let Ok(mut f) = File::open(path_str) else {
        return false;
    };
    let mut buf = [0u8; 32];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    let name = buf[..n].trim_ascii_end();
    PROCESS_NAMES.contains(&name)
}

/// Fast single-syscall check that a previously found PID is still the game.
pub fn is_game_pid(pid: u32) -> bool {
    comm_matches(pid)
}

pub fn find_game_pid() -> Option<u32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let bytes = name.as_bytes();
        if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = std::str::from_utf8(bytes).ok()?.parse::<u32>() else {
            continue;
        };
        if comm_matches(pid) {
            return Some(pid);
        }
    }
    None
}

struct ChunkWork {
    addr: u64,
    len: usize,
}

/// Chunks overlap by this many bytes so a match on a boundary is not lost.
/// A match that starts inside the overlap is seen twice.
pub const OVERLAP: u64 = 32 * 1024;
/// 2 MiB chunks keep each worker's working set inside L3 cache.
const CHUNK: u64 = 2 << 20;

fn build_chunks(pid: u32) -> Result<Vec<ChunkWork>> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .with_context(|| format!("read /proc/{pid}/maps"))?;
    let mut work = Vec::with_capacity(2048);
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let (Some(range), Some(perms)) = (parts.next(), parts.next()) else {
            continue;
        };
        // Skip unreadable regions, mapped files (DLLs, fonts, pak files), and
        // kernel pseudo-mappings ([vvar], [vdso], [vsyscall]).
        if !perms.starts_with('r') {
            continue;
        }
        if let Some(path) = parts.nth(3)
            && (path.starts_with('/') || matches!(path, "[vvar]" | "[vdso]" | "[vsyscall]"))
        {
            continue;
        }
        let Some((a, b)) = range.split_once('-') else { continue };
        let (Ok(start), Ok(end)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) else {
            continue;
        };
        let mut pos = start;
        while pos < end {
            let len = (end - pos).min(CHUNK + OVERLAP) as usize;
            work.push(ChunkWork { addr: pos, len });
            pos = pos.saturating_add(CHUNK);
        }
    }
    Ok(work)
}

/// Scans the process's anonymous memory in parallel across worker threads,
/// using L3-friendly chunks and lock-free `pread` (`FileExt::read_at`).
pub fn scan_chunks_parallel<T: Send>(
    pid: u32,
    scan_fn: impl Fn(u64, &[u8], &mut Vec<T>) + Sync,
) -> Result<Vec<T>> {
    let mem = File::open(format!("/proc/{pid}/mem")).with_context(|| {
        format!("cannot open /proc/{pid}/mem (see README: ptrace permissions)")
    })?;
    let work = build_chunks(pid)?;
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);
    let mem_ref = &mem;
    let work_ref = &work;
    let next_ref = &next;
    let scan_ref = &scan_fn;

    let mut per_thread: Vec<Vec<T>> = Vec::with_capacity(workers);
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(s.spawn(move || {
                let mut buf = vec![0u8; (CHUNK + OVERLAP) as usize];
                let mut local = Vec::new();
                loop {
                    let i = next_ref.fetch_add(1, Ordering::Relaxed);
                    if i >= work_ref.len() {
                        break;
                    }
                    let cw = &work_ref[i];
                    if let Ok(n) = mem_ref.read_at(&mut buf[..cw.len], cw.addr) {
                        scan_ref(cw.addr, &buf[..n], &mut local);
                    }
                }
                local
            }));
        }
        for h in handles {
            per_thread.push(h.join().unwrap());
        }
    });

    let total: usize = per_thread.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for v in per_thread {
        out.extend(v);
    }
    Ok(out)
}

#[inline]
fn is_hex(b: &[u8]) -> bool {
    b.iter().all(|c| c.is_ascii_hexdigit())
}

#[inline]
fn digits_slice(buf: &[u8], at: usize) -> Option<&str> {
    let rest = buf.get(at..)?;
    let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    (n > 0).then(|| std::str::from_utf8(&rest[..n]).unwrap())
}

/// `"Nonce":<digits>` with `"id":"<24 hex>"` somewhere within the same login JSON.
fn scan_login_json(
    buf: &[u8],
    nonce_finder: &memmem::Finder<'_>,
    id_finder: &memmem::Finder<'_>,
    out: &mut Vec<Credentials>,
) {
    const WINDOW: usize = 16 * 1024;
    for hit in nonce_finder.find_iter(buf) {
        let Some(nonce) = digits_slice(buf, hit + 8) else {
            continue;
        };
        let lo = hit.saturating_sub(WINDOW);
        let hi = (hit + WINDOW).min(buf.len());
        let window = &buf[lo..hi];
        for id_at in id_finder.find_iter(window) {
            let id = &window[id_at + 6..];
            if id.len() > 24 && id[24] == b'"' && is_hex(&id[..24]) {
                out.push(Credentials {
                    account_id: std::str::from_utf8(&id[..24]).unwrap().to_owned(),
                    nonce: nonce.to_owned(),
                });
                break;
            }
        }
    }
}

/// `accountId=<24 hex>&nonce=<digits>` as found in request URLs.
fn scan_query_strings(
    buf: &[u8],
    acct_finder: &memmem::Finder<'_>,
    out: &mut Vec<Credentials>,
) {
    for hit in acct_finder.find_iter(buf) {
        let id = &buf[hit + 10..];
        if id.len() < 24 + 7 || !is_hex(&id[..24]) || &id[24..31] != b"&nonce=" {
            continue;
        }
        if let Some(nonce) = digits_slice(id, 31) {
            out.push(Credentials {
                account_id: std::str::from_utf8(&id[..24]).unwrap().to_owned(),
                nonce: nonce.to_owned(),
            });
        }
    }
}

/// Returns candidate credentials, the most frequently seen first.
pub fn scan(pid: u32) -> Result<Vec<Credentials>> {
    let nonce_finder = memmem::Finder::new(b"\"Nonce\":");
    let id_finder = memmem::Finder::new(b"\"id\":\"");
    let acct_finder = memmem::Finder::new(b"accountId=");

    let found = scan_chunks_parallel(pid, |_, chunk, out| {
        scan_login_json(chunk, &nonce_finder, &id_finder, out);
        scan_query_strings(chunk, &acct_finder, out);
    })?;

    if found.is_empty() {
        bail!("no session found in game memory; log in fully, then try again");
    }
    let mut counts: AHashMap<Credentials, usize> = AHashMap::with_capacity(found.len());
    for c in found {
        *counts.entry(c).or_default() += 1;
    }
    let mut counted: Vec<(Credentials, usize)> = counts.into_iter().collect();
    counted.sort_unstable_by_key(|c| std::cmp::Reverse(c.1));
    Ok(counted.into_iter().map(|(c, _)| c).collect())
}
