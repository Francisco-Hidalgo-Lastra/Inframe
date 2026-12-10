//! Daily market history and what stands out in it.
//!
//! relics.run publishes one statistics file per day. `History` keeps the last
//! `DAYS` of them, reduced to the numbers the Market tab uses, so the tab can
//! show prices over time without one warframe.market request per item.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::channel;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::market;
use crate::model::MarketKey;

/// Days of history kept, ending yesterday.
pub const DAYS: usize = 14;
/// Days averaged for "now" and for "a week ago" in price changes.
const WINDOW: usize = 3;
/// Days between the two windows of a price change.
pub const SPAN: usize = 7;

fn history_dir() -> PathBuf {
    market::cache_dir().join("history")
}

/// One item variant on one day, as stored in the compact daily files.
#[derive(Serialize, Deserialize)]
struct DayRow {
    id: String,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    /// Median of completed sales.
    #[serde(default)]
    median: Option<f32>,
    /// Completed sales.
    #[serde(default)]
    volume: u32,
    /// Highest buy order seen that day.
    #[serde(default)]
    bid: Option<f32>,
    /// Lowest sell order seen that day.
    #[serde(default)]
    ask: Option<f32>,
}

#[derive(Deserialize)]
struct RawStat {
    item_id: String,
    order_type: String,
    #[serde(default)]
    mod_rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    volume: f64,
    #[serde(default)]
    median: f64,
    #[serde(default)]
    min_price: f64,
    #[serde(default)]
    max_price: f64,
    #[serde(default)]
    cyan_stars: Option<u64>,
    #[serde(default)]
    amber_stars: Option<u64>,
}

/// Reduces one relics.run file to a row per item variant.
fn compact(raw: &[u8]) -> Result<Vec<DayRow>> {
    let dump: HashMap<String, Vec<RawStat>> =
        serde_json::from_slice(raw).context("price file is not valid")?;
    let mut rows: HashMap<(String, Option<u64>, Option<String>), DayRow> = HashMap::new();
    for s in dump.into_values().flatten() {
        // Ayatan sculptures list socketed variants too; keep the empty ones.
        if s.cyan_stars.unwrap_or(0) > 0 || s.amber_stars.unwrap_or(0) > 0 {
            continue;
        }
        let key = (s.item_id.clone(), s.mod_rank, s.subtype.clone());
        let row = rows.entry(key).or_insert_with(|| DayRow {
            id: s.item_id,
            rank: s.mod_rank,
            subtype: s.subtype,
            median: None,
            volume: 0,
            bid: None,
            ask: None,
        });
        match s.order_type.as_str() {
            "closed" if row.median.is_none() => {
                row.median = Some(s.median as f32);
                row.volume = s.volume as u32;
            }
            "buy" if row.bid.is_none() => row.bid = Some(s.max_price as f32),
            "sell" if row.ask.is_none() => row.ask = Some(s.min_price as f32),
            _ => {}
        }
    }
    Ok(rows.into_values().collect())
}

/// The compact rows of one day: from the cache, from the full file the price
/// book already downloaded, or from relics.run. `None` when the day has no file.
fn load_day(agent: &ureq::Agent, date: &str) -> Result<Option<Vec<DayRow>>> {
    let path = history_dir().join(format!("{date}.json"));
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(rows) = serde_json::from_slice(&bytes)
    {
        return Ok(Some(rows));
    }
    let full = market::cache_dir().join(format!("prices-{date}.json"));
    let raw = match std::fs::read(&full) {
        Ok(bytes) => bytes,
        Err(_) => match market::download(agent, &market::dump_url(date))? {
            Some(bytes) => bytes,
            None => return Ok(None),
        },
    };
    let rows = compact(&raw)?;
    std::fs::write(&path, serde_json::to_vec(&rows)?)?;
    Ok(Some(rows))
}

/// Subtypes as warframe.market spells them. Unknown ones are skipped, since
/// `MarketKey` holds static strings.
fn known_subtype(s: &str) -> Option<&'static str> {
    const ALL: [&str; 15] = [
        "intact",
        "exceptional",
        "flawless",
        "radiant",
        "blueprint",
        "crafted",
        "small",
        "medium",
        "large",
        "basic",
        "adorned",
        "magnificent",
        "revealed",
        "unrevealed",
        "fortified",
    ];
    ALL.into_iter().find(|&k| k == s)
}

/// One tradable item variant over the days of a `History`.
pub struct Entry {
    pub key: MarketKey,
    pub name: String,
    pub category: Category,
    /// Game path, when warframe.market knows it.
    pub path: Option<String>,
    pub max_rank: Option<u64>,
    /// One value per day of `History::dates`, oldest first.
    pub median: Vec<Option<f32>>,
    pub volume: Vec<u32>,
    pub bid: Vec<Option<f32>>,
    pub ask: Vec<Option<f32>>,
}

impl Entry {
    /// Name with the rank or refinement when the item has variants.
    pub fn title(&self) -> String {
        match (self.key.rank, self.key.subtype, self.max_rank) {
            (_, Some(sub), _) => format!("{} ({sub})", self.name),
            (Some(r), None, Some(max)) if r >= max => format!("{} (max rank)", self.name),
            (Some(_), None, _) => format!("{} (unranked)", self.name),
            _ => self.name.clone(),
        }
    }

    fn last(&self) -> usize {
        self.median.len().saturating_sub(1)
    }

    /// What it sold for on the last day, or failing that the cheapest listing.
    pub fn price(&self) -> Option<f32> {
        let d = self.last();
        self.median.get(d).copied().flatten().or(self.ask.get(d).copied().flatten())
    }

    pub fn last_volume(&self) -> u32 {
        self.volume.last().copied().unwrap_or(0)
    }

    /// Mean completed sales per day over the last `SPAN` days.
    pub fn daily_sales(&self) -> f32 {
        let n = self.volume.len();
        let days = &self.volume[n.saturating_sub(SPAN)..];
        days.iter().sum::<u32>() as f32 / days.len().max(1) as f32
    }

    pub fn last_bid(&self) -> Option<f32> {
        self.bid.last().copied().flatten()
    }

    pub fn last_ask(&self) -> Option<f32> {
        self.ask.last().copied().flatten()
    }

    /// Sales-weighted mean of the daily medians over `days`, and the sales.
    fn mean(&self, days: std::ops::Range<usize>) -> Option<(f32, u32)> {
        let (mut sum, mut sales) = (0.0, 0);
        for d in days {
            if let (Some(Some(m)), Some(&v)) = (self.median.get(d), self.volume.get(d)) {
                sum += m * v as f32;
                sales += v;
            }
        }
        (sales > 0).then(|| (sum / sales as f32, sales))
    }

    /// The price now against `SPAN` days earlier, each a sales-weighted mean
    /// over `WINDOW` days, with the sales of the smaller window.
    pub fn change(&self) -> Option<Change> {
        let n = self.median.len();
        if n < SPAN + WINDOW {
            return None;
        }
        let (now, recent) = self.mean(n - WINDOW..n)?;
        let (before, older) = self.mean(n - WINDOW - SPAN..n - SPAN)?;
        Some(Change {
            before,
            now,
            sales: recent.min(older),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub before: f32,
    pub now: f32,
    /// Completed sales in the quieter of the two windows.
    pub sales: u32,
}

impl Change {
    pub fn ratio(&self) -> f32 {
        self.now / self.before - 1.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    PrimeSets,
    PrimeParts,
    Mods,
    Arcanes,
    Relics,
    Other,
}

impl Category {
    pub const ALL: [Self; 6] = [
        Self::PrimeSets,
        Self::PrimeParts,
        Self::Mods,
        Self::Arcanes,
        Self::Relics,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PrimeSets => "Prime sets",
            Self::PrimeParts => "Prime parts",
            Self::Mods => "Mods",
            Self::Arcanes => "Arcanes",
            Self::Relics => "Relics",
            Self::Other => "Other",
        }
    }

    fn from_tags(tags: &[&str]) -> Self {
        let has = |t: &str| tags.contains(&t);
        if has("set") {
            Self::PrimeSets
        } else if has("relic") {
            Self::Relics
        } else if has("arcane_enhancement") {
            Self::Arcanes
        } else if has("mod") {
            Self::Mods
        } else if has("prime") && (has("component") || has("blueprint")) {
            Self::PrimeParts
        } else {
            Self::Other
        }
    }
}

struct ItemMeta {
    slug: String,
    name: String,
    category: Category,
    path: Option<String>,
    max_rank: Option<u64>,
}

/// Prices of every tradable item over the last `DAYS` days.
#[derive(Default)]
pub struct History {
    /// YYYY-MM-DD, oldest first.
    pub dates: Vec<String>,
    pub entries: Vec<Entry>,
    by_key: HashMap<MarketKey, usize>,
    by_path: HashMap<String, usize>,
}

impl History {
    /// Loads the cached days and downloads the missing ones. Run it after
    /// `PriceBook::load`, which fetches the item list this reads.
    pub fn load() -> Result<Self> {
        std::fs::create_dir_all(history_dir())?;
        let items: Value = serde_json::from_slice(
            &std::fs::read(market::cache_dir().join("items.json"))
                .context("no warframe.market item list")?,
        )?;
        let mut meta = HashMap::new();
        for it in items["data"].as_array().into_iter().flatten() {
            let (Some(id), Some(slug)) = (it["id"].as_str(), it["slug"].as_str()) else {
                continue;
            };
            let tags: Vec<&str> = it["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            meta.insert(
                id.to_owned(),
                ItemMeta {
                    slug: slug.to_owned(),
                    name: it["i18n"]["en"]["name"].as_str().unwrap_or(slug).to_owned(),
                    category: Category::from_tags(&tags),
                    path: it["gameRef"].as_str().map(str::to_owned),
                    max_rank: it["maxRank"].as_u64(),
                },
            );
        }

        // Four downloads at a time; each day's file is about 4 MB.
        let today = market::today();
        let dates: Vec<String> = (1..=DAYS as i64)
            .rev()
            .map(|back| market::civil_date(today - back))
            .collect();
        let (tx, rx) = channel();
        std::thread::scope(|s| {
            for chunk in dates.chunks(DAYS.div_ceil(4)) {
                let tx = tx.clone();
                s.spawn(move || {
                    let agent = market::agent();
                    for date in chunk {
                        let _ = tx.send((date.clone(), load_day(&agent, date)));
                    }
                });
            }
        });
        drop(tx);
        let mut days: HashMap<String, Vec<DayRow>> = HashMap::new();
        for (date, res) in rx {
            if let Some(rows) = res.with_context(|| format!("price history of {date}"))? {
                days.insert(date, rows);
            }
        }
        clean_old_days(&dates);

        // The newest file can be missing in the first hours after midnight UTC.
        let dates: Vec<String> = dates.into_iter().filter(|d| days.contains_key(d)).collect();
        let n = dates.len();
        let mut out = Self {
            dates,
            ..Self::default()
        };
        for (day, date) in out.dates.iter().enumerate() {
            for row in &days[date] {
                let Some(m) = meta.get(&row.id) else { continue };
                let subtype = match &row.subtype {
                    Some(s) => match known_subtype(s) {
                        Some(k) => Some(k),
                        None => continue,
                    },
                    None => None,
                };
                let key = MarketKey {
                    slug: m.slug.clone(),
                    rank: row.rank,
                    subtype,
                };
                let i = *out.by_key.entry(key.clone()).or_insert_with(|| {
                    out.entries.push(Entry {
                        key,
                        name: m.name.clone(),
                        category: m.category,
                        path: m.path.clone(),
                        max_rank: m.max_rank,
                        median: vec![None; n],
                        volume: vec![0; n],
                        bid: vec![None; n],
                        ask: vec![None; n],
                    });
                    out.entries.len() - 1
                });
                let e = &mut out.entries[i];
                e.median[day] = row.median;
                e.volume[day] = row.volume;
                e.bid[day] = row.bid;
                e.ask[day] = row.ask;
            }
        }
        for (i, e) in out.entries.iter().enumerate() {
            if let Some(p) = &e.path
                && e.key.rank.is_none()
                && e.key.subtype.is_none()
            {
                out.by_path.insert(p.clone(), i);
            }
        }
        Ok(out)
    }

    /// The entry of an item variant. Partly ranked mods fall back to unranked.
    pub fn find(&self, key: &MarketKey) -> Option<usize> {
        self.by_key.get(key).copied().or_else(|| {
            let unranked = MarketKey {
                rank: Some(0),
                ..key.clone()
            };
            key.rank.and_then(|_| self.by_key.get(&unranked).copied())
        })
    }

    /// The plain entry of a game path: no rank, no refinement.
    pub fn by_path(&self, path: &str) -> Option<usize> {
        self.by_path.get(path).copied()
    }
}

fn clean_old_days(keep: &[String]) {
    let Ok(entries) = std::fs::read_dir(history_dir()) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !keep.iter().any(|d| name == format!("{d}.json")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// An item whose highest bid was above its lowest listing: buy from the
/// seller, sell to the buyer.
pub struct Flip {
    pub entry: usize,
    pub buy: f32,
    pub sell: f32,
    /// Of the last `SPAN` days, how many had a bid above the lowest listing.
    pub days: usize,
}

impl Flip {
    pub fn margin(&self) -> f32 {
        self.sell - self.buy
    }
}

/// Items whose last day had a bid above the lowest listing, by margin.
/// These are daily extremes, not orders that stood at the same moment.
pub fn flips(h: &History, keep: impl Fn(&Entry) -> bool) -> Vec<Flip> {
    let mut out: Vec<Flip> = h
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| keep(e))
        .filter_map(|(i, e)| {
            let (buy, sell) = (e.last_ask()?, e.last_bid()?);
            // A margin under 2p, or under 5% of the price, isn't worth a trade.
            if sell - buy < 2.0 || sell < buy * 1.05 {
                return None;
            }
            // A listing under half the sold price, or a bid over twice it, is
            // most likely a typo or a wrong rank, gone before anyone could
            // trade. Without sales in the last week there is no price to check.
            let n = e.median.len();
            let (m, _) = e.mean(n.saturating_sub(SPAN)..n)?;
            if buy < m * 0.5 || sell > m * 2.0 {
                return None;
            }
            let n = e.bid.len();
            let days = (n.saturating_sub(SPAN)..n)
                .filter(|&d| matches!((e.bid[d], e.ask[d]), (Some(b), Some(a)) if b > a))
                .count();
            Some(Flip {
                entry: i,
                buy,
                sell,
                days,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (b.margin() * b.days as f32)
            .total_cmp(&(a.margin() * a.days as f32))
            .then(b.margin().total_cmp(&a.margin()))
    });
    out
}

/// Price changes over `SPAN` days, biggest rise first. Items under 5p are
/// left out: a 1p item that sells for 2p doubles without meaning much.
pub fn movers(h: &History, keep: impl Fn(&Entry) -> bool) -> Vec<(usize, Change)> {
    let mut out: Vec<(usize, Change)> = h
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| keep(e))
        .filter_map(|(i, e)| Some((i, e.change()?)))
        .filter(|(_, c)| c.before >= 5.0 && c.sales >= WINDOW as u32)
        .collect();
    out.sort_by(|a, b| b.1.ratio().total_cmp(&a.1.ratio()));
    out
}

/// Items that sold far more on the last day than they usually do.
pub struct Spike {
    pub entry: usize,
    pub sales: u32,
    /// Mean daily sales over the days before.
    pub usual: f32,
}

/// At least 10 sales and twice the usual, biggest jump first.
pub fn spikes(h: &History, keep: impl Fn(&Entry) -> bool) -> Vec<Spike> {
    let mut out: Vec<Spike> = h
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| keep(e))
        .filter_map(|(i, e)| {
            let n = e.volume.len();
            if n < 4 {
                return None;
            }
            let sales = e.volume[n - 1];
            let usual = e.volume[..n - 1].iter().sum::<u32>() as f32 / (n - 1) as f32;
            (sales >= 10 && sales as f32 >= usual * 2.0).then_some(Spike {
                entry: i,
                sales,
                usual,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (b.sales as f32 / b.usual.max(1.0)).total_cmp(&(a.sales as f32 / a.usual.max(1.0)))
    });
    out
}

/// A prime set priced against its parts.
pub struct SetDeal {
    /// Entry of the set.
    pub entry: usize,
    /// Entry of each part and how many the set takes.
    pub parts: Vec<(usize, u64)>,
    pub set_price: f32,
    pub parts_price: f32,
}

impl SetDeal {
    /// Positive when the set sells for more than its parts cost.
    pub fn gain(&self) -> f32 {
        self.set_price - self.parts_price
    }
}

/// Sets and parts at their last-day price, biggest gap either way first.
/// Sets with a part that has no price are left out.
pub fn set_deals(
    h: &History,
    cat: &crate::catalog::Catalog,
    keep: impl Fn(&Entry) -> bool,
) -> Vec<SetDeal> {
    let mut out: Vec<SetDeal> = cat
        .sets()
        .iter()
        .filter_map(|def| {
            let entry = h.by_path(&def.result)?;
            if !keep(&h.entries[entry]) {
                return None;
            }
            let set_price = h.entries[entry].price()?;
            let mut parts = vec![(h.by_path(&def.blueprint)?, 1)];
            for p in &def.parts {
                parts.push((h.by_path(&p.path)?, p.needed));
            }
            let parts_price = parts
                .iter()
                .map(|&(i, n)| h.entries[i].price().map(|p| p * n as f32))
                .sum::<Option<f32>>()?;
            Some(SetDeal {
                entry,
                parts,
                set_price,
                parts_price,
            })
        })
        .collect();
    out.sort_by(|a, b| b.gain().abs().total_cmp(&a.gain().abs()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(median: &[Option<f32>], volume: &[u32]) -> Entry {
        let n = median.len();
        Entry {
            key: MarketKey {
                slug: "x".into(),
                rank: None,
                subtype: None,
            },
            name: "X".into(),
            category: Category::Other,
            path: None,
            max_rank: None,
            median: median.to_vec(),
            volume: volume.to_vec(),
            bid: vec![None; n],
            ask: vec![None; n],
        }
    }

    #[test]
    fn change_weights_by_sales() {
        // Days 0..3 a week before days 7..10.
        let mut m = vec![Some(10.0); 10];
        m[7] = Some(20.0);
        m[8] = Some(20.0);
        m[9] = Some(40.0);
        let mut v = vec![1; 10];
        v[9] = 2;
        let c = entry(&m, &v).change().unwrap();
        assert_eq!(c.before, 10.0);
        assert_eq!(c.now, 30.0);
        assert_eq!(c.sales, 3);
        assert!((c.ratio() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn change_needs_enough_days() {
        assert!(entry(&[Some(1.0); 9], &[1; 9]).change().is_none());
    }

    #[test]
    fn titles() {
        let mut e = entry(&[], &[]);
        e.key.subtype = Some("radiant");
        assert_eq!(e.title(), "X (radiant)");
        e.key.subtype = None;
        e.key.rank = Some(10);
        e.max_rank = Some(10);
        assert_eq!(e.title(), "X (max rank)");
        e.key.rank = Some(0);
        assert_eq!(e.title(), "X (unranked)");
    }

    /// Prints what the Market tab would show: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "downloads two weeks of prices"]
    fn saved_history() {
        let h = History::load().unwrap();
        println!("days {:?}, entries {}", h.dates, h.entries.len());
        let keep = |e: &Entry| e.last_volume() >= 3;
        for f in flips(&h, keep).iter().take(10) {
            let e = &h.entries[f.entry];
            println!("flip {} buy {} sell {} days {} sold {}", e.title(), f.buy, f.sell, f.days, e.last_volume());
        }
        let m = movers(&h, |e| e.daily_sales() >= 3.0);
        for (i, c) in m.iter().take(6).chain(m.iter().rev().take(6)) {
            println!("move {} {:.0} -> {:.0} ({:+.0}%) sales {}", h.entries[*i].title(), c.before, c.now, c.ratio() * 100.0, c.sales);
        }
        for s in spikes(&h, |_| true).iter().take(6) {
            println!("spike {} {} vs {:.1}", h.entries[s.entry].title(), s.sales, s.usual);
        }
        let cat = crate::catalog::Catalog::load(false).unwrap();
        for d in set_deals(&h, &cat, |_| true).iter().take(8) {
            println!("set {} set {} parts {}", h.entries[d.entry].title(), d.set_price, d.parts_price);
        }
    }
}
