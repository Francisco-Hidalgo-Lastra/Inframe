//! `inframe --probe`: records where relic reward names sit in game memory,
//! to check or tune the reward detection in `rewards.rs`.
//!
//! The probe tails EE.log and, around each reward screen, saves every string
//! in memory that is the English name of a relic reward.
//!
//! Output goes to `~/.local/share/inframe/probe/<start time>/`:
//! - `<n>-<label>.jsonl`: one line per string, with its address, whether it
//!   sits in a reward card's buffer, the 16 bytes before it and the bytes
//!   after its NUL, in hex.
//! - `ee.log`: every EE.log line seen while the probe ran.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::json;

use crate::catalog::Catalog;
use crate::memory;
use crate::rewards::{self, LogTail};

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn snapshot(pid: u32, names: &HashSet<String>, path: &Path) -> Result<usize> {
    let mut out = BufWriter::new(File::create(path)?);
    let hits = rewards::scan(pid, names)?;
    for h in &hits {
        let line = json!({
            "addr": format!("{:#x}", h.addr),
            "text": h.text,
            "on_card": h.on_card(),
            "before": hex(&h.before),
            "after": hex(&h.after),
        });
        writeln!(out, "{line}")?;
    }
    out.flush()?;
    Ok(hits.len())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn run() -> Result<()> {
    let cat = Catalog::load(false).context("load item data")?;
    let names: HashSet<String> = cat.reward_paths_by_name().into_keys().collect();
    println!("{} reward names", names.len());

    let dir = dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe/probe")
        .join(now_secs().to_string());
    std::fs::create_dir_all(&dir)?;
    println!("writing to {}", dir.display());
    let mut log_copy = File::create(dir.join("ee.log"))?;

    let pid = memory::find_game_pid().context("Warframe is not running")?;
    println!("reading {}", rewards::ee_log_path(pid).display());

    let mut count = 0;
    let mut take = |label: &str| -> Result<()> {
        count += 1;
        let path = dir.join(format!("{count:02}-{label}.jsonl"));
        let t = Instant::now();
        let n = snapshot(pid, &names, &path)?;
        println!(
            "[{}] snapshot {count:02}-{label}: {n} strings in {:.1}s",
            now_secs(),
            t.elapsed().as_secs_f32()
        );
        Ok(())
    };
    take("start")?;

    let mut log = LogTail::new(rewards::ee_log_path(pid));
    let mut pending: Vec<(Instant, &'static str)> = Vec::new();
    let triggers: HashMap<&str, &[(u64, &'static str)]> = HashMap::from([
        (
            "ProjectionRewardChoice.lua: Relic rewards initialized",
            &[(300, "initialized")][..],
        ),
        (
            "ProjectionRewardChoice.lua: Got rewards",
            &[(300, "got"), (2500, "got-2s"), (5000, "got-5s"), (8000, "got-8s")][..],
        ),
    ]);
    loop {
        if memory::find_game_pid() != Some(pid) {
            println!("Warframe closed");
            return Ok(());
        }
        for line in log.lines() {
            log_copy.write_all(line.as_bytes())?;
            log_copy.write_all(b"\n")?;
            if line.contains("ProjectionRewardChoice.lua") {
                println!("[{}] {line}", now_secs());
            }
            for (trigger, shots) in &triggers {
                if line.contains(trigger) {
                    for &(ms, label) in *shots {
                        pending.push((Instant::now() + Duration::from_millis(ms), label));
                    }
                }
            }
        }
        pending.sort_by_key(|p| p.0);
        while pending.first().is_some_and(|p| p.0 <= Instant::now()) {
            let (_, label) = pending.remove(0);
            take(label)?;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
