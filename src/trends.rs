//! Daily market history and what stands out in it.
//!
//! relics.run publishes one statistics file per day. `History` keeps the last
//! `DAYS` of them, reduced to the numbers the Market tab uses, so the tab can
//! show prices over time without one warframe.market request per item.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;

use ahash::AHashMap;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::bincache;
use crate::market::{self, Price};
use crate::model::{MarketKey, MarketKeyRef};

/// Days of history kept, ending yesterday.
pub const DAYS: usize = 14;
/// Days averaged for "now" and for "a week ago" in price changes.
const WINDOW: usize = 3;
/// Days between the two windows of a price change.
pub const SPAN: usize = 7;

const DAY_MAGIC: &[u8; 4] = b"IFDR";
const DAY_VERSION: u32 = 2;

fn history_dir() -> PathBuf {
    market::cache_dir().join("history")
}

/// Subtypes as warframe.market spells them. Unknown ones are skipped, since
/// `MarketKey` holds static strings.
pub(crate) const SUBTYPES: [&str; 15] = [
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

pub(crate) fn subtype_code(s: Option<&str>) -> Option<u8> {
    match s {
        None => Some(0),
        Some(s) => SUBTYPES.iter().position(|&k| k == s).map(|i| (i + 1) as u8),
    }
}

pub(crate) fn subtype_from_code(code: u8) -> Option<Option<&'static str>> {
    match code {
        0 => Some(None),
        c if (c as usize) <= SUBTYPES.len() => Some(Some(SUBTYPES[c as usize - 1])),
        _ => None,
    }
}

/// One item variant on one day, as stored in the compact daily files.
pub(crate) struct DayRow {
    pub id: String,
    pub rank: Option<u64>,
    pub sub_code: u8,
    /// Median of completed sales.
    pub median: Option<f32>,
    /// Completed sales.
    pub volume: u32,
}

#[derive(Deserialize)]
struct LegacyJsonDayRow {
    id: String,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    median: Option<f32>,
    #[serde(default)]
    volume: u32,
}

impl DayRow {
    fn write_vec_bin(rows: &[Self]) -> Vec<u8> {
        let mut w = bincache::Writer::with_capacity(rows.len() * 34 + 16);
        for &b in DAY_MAGIC {
            w.u8(b);
        }
        w.u32(DAY_VERSION);
        w.len(rows.len());
        for r in rows {
            w.str(&r.id);
            w.u8(r.rank.map_or(255, |x| x.min(254) as u8));
            w.u8(r.sub_code);
            w.opt_f32(r.median);
            w.u32(r.volume);
        }
        w.into_bytes()
    }

    fn read_vec_bin(bytes: &[u8]) -> Option<Vec<Self>> {
        let mut r = bincache::Reader::new(bytes);
        if r.take(4)? != DAY_MAGIC {
            return None;
        }
        let ver = r.u32()?;
        let n = r.len()?;
        let mut out = Vec::with_capacity(n);
        match ver {
            2 => {
                for _ in 0..n {
                    let id = r.string()?;
                    let rank = match r.u8()? {
                        255 => None,
                        x => Some(u64::from(x)),
                    };
                    let sub_code = r.u8()?;
                    let median = r.opt_f32()?;
                    let volume = r.u32()?;
                    out.push(Self {
                        id,
                        rank,
                        sub_code,
                        median,
                        volume,
                    });
                }
            }
            1 => {
                for _ in 0..n {
                    let id = r.string()?;
                    let rank = match r.u8()? {
                        255 => None,
                        x => Some(u64::from(x)),
                    };
                    let subtype = r.opt_string()?;
                    let median = r.opt_f32()?;
                    let volume = r.u32()?;
                    if let Some(sub_code) = subtype_code(subtype.as_deref()) {
                        out.push(Self {
                            id,
                            rank,
                            sub_code,
                            median,
                            volume,
                        });
                    }
                }
            }
            _ => return None,
        }
        r.is_eof().then_some(out)
    }
}

/// Streaming single-pass compaction of one relics.run file into a row per item
/// variant that sold. Skips outer map keys and drops buy/sell/star-socketed
/// entries before heap-allocating `String`s.
fn compact(raw: &[u8]) -> Result<Vec<DayRow>> {
    struct StatVisitor<'r, 'de>(&'r mut AHashMap<(Cow<'de, str>, Option<u64>, u8), DayRow>);

    impl<'de> Visitor<'de> for StatVisitor<'_, 'de> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a relics.run stat object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            let mut item_id: Option<Cow<'de, str>> = None;
            let mut is_closed = false;
            let mut mod_rank: Option<u64> = None;
            let mut subtype: Option<Cow<'de, str>> = None;
            let mut volume: f64 = 0.0;
            let mut median: f64 = 0.0;
            let mut has_stars = false;

            while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                match k.as_ref() {
                    "item_id" => item_id = map.next_value::<Option<Cow<'de, str>>>()?,
                    "order_type" => {
                        if let Some(ot) = map.next_value::<Option<Cow<'de, str>>>()? {
                            is_closed = ot == "closed";
                        }
                    }
                    "mod_rank" => mod_rank = map.next_value::<Option<u64>>()?,
                    "subtype" => subtype = map.next_value::<Option<Cow<'de, str>>>()?,
                    "volume" => volume = map.next_value::<Option<f64>>()?.unwrap_or(0.0),
                    "median" => median = map.next_value::<Option<f64>>()?.unwrap_or(0.0),
                    "cyan_stars" | "amber_stars" => {
                        if map.next_value::<Option<u64>>()?.unwrap_or(0) > 0 {
                            has_stars = true;
                        }
                    }
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }

            if !is_closed || has_stars {
                return Ok(());
            }
            let Some(id) = item_id else { return Ok(()) };
            let Some(sub_code) = subtype_code(subtype.as_deref()) else {
                return Ok(());
            };
            let key = (id, mod_rank, sub_code);
            if !self.0.contains_key(&key) {
                let id_owned = key.0.as_ref().to_owned();
                self.0.insert(
                    key,
                    DayRow {
                        id: id_owned,
                        rank: mod_rank,
                        sub_code,
                        median: Some(median as f32),
                        volume: volume as u32,
                    },
                );
            }
            Ok(())
        }
    }

    struct StatSeed<'r, 'de>(&'r mut AHashMap<(Cow<'de, str>, Option<u64>, u8), DayRow>);
    impl<'de> serde::de::DeserializeSeed<'de> for &mut StatSeed<'_, 'de> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<(), D::Error> {
            deserializer.deserialize_map(StatVisitor(self.0))
        }
    }

    struct VecSeed<'r, 'de>(&'r mut AHashMap<(Cow<'de, str>, Option<u64>, u8), DayRow>);
    impl<'de> serde::de::DeserializeSeed<'de> for VecSeed<'_, 'de> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<(), D::Error> {
            struct SeqV<'r, 'de>(&'r mut AHashMap<(Cow<'de, str>, Option<u64>, u8), DayRow>);
            impl<'de> Visitor<'de> for SeqV<'_, 'de> {
                type Value = ();
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a list of stats")
                }
                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<(), A::Error> {
                    let mut seed = StatSeed(self.0);
                    while seq.next_element_seed(&mut seed)?.is_some() {}
                    Ok(())
                }
            }
            deserializer.deserialize_seq(SeqV(self.0))
        }
    }

    struct RootVisitor;
    impl<'de> Visitor<'de> for RootVisitor {
        type Value = Vec<DayRow>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("relics.run history map")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut rows = AHashMap::with_capacity(6_500);
            while map.next_key::<IgnoredAny>()?.is_some() {
                map.next_value_seed(VecSeed(&mut rows))?;
            }
            Ok(rows.into_values().collect())
        }
    }

    let mut de = serde_json::Deserializer::from_slice(raw);
    serde::Deserializer::deserialize_map(&mut de, RootVisitor)
        .context("price file is not valid")
}

/// The compact rows of one day: from the binary cache, an older JSON cache,
/// from the full file, or from relics.run. `None` when the day has no file.
fn load_day(agent: &ureq::Agent, date: &str) -> Result<Option<Vec<DayRow>>> {
    let bin_path = history_dir().join(format!("{date}.bin"));
    if let Ok(bytes) = std::fs::read(&bin_path)
        && let Some(rows) = DayRow::read_vec_bin(&bytes)
    {
        return Ok(Some(rows));
    }
    let json_path = history_dir().join(format!("{date}.json"));
    if let Ok(bytes) = std::fs::read(&json_path)
        && let Ok(legacy) = serde_json::from_slice::<Vec<LegacyJsonDayRow>>(&bytes)
    {
        let rows: Vec<DayRow> = legacy
            .into_iter()
            .filter_map(|r| {
                Some(DayRow {
                    id: r.id,
                    rank: r.rank,
                    sub_code: subtype_code(r.subtype.as_deref())?,
                    median: r.median,
                    volume: r.volume,
                })
            })
            .collect();
        bincache::write_atomic(&bin_path, &DayRow::write_vec_bin(&rows));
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
    bincache::write_atomic(&bin_path, &DayRow::write_vec_bin(&rows));
    Ok(Some(rows))
}

/// The last `DAYS` days, ending yesterday, oldest first.
pub(crate) fn window(today: i64) -> Vec<String> {
    (1..=DAYS as i64)
        .rev()
        .map(|back| market::civil_date(today - back))
        .collect()
}

/// The compact rows of each date that has a file, four work-stealing workers at a time.
pub(crate) fn load_days(dates: &[String]) -> Result<AHashMap<String, Vec<DayRow>>> {
    std::fs::create_dir_all(history_dir())?;
    let (tx, rx) = channel();
    let next = AtomicUsize::new(0);
    let workers = dates.len().min(4);
    std::thread::scope(|s| {
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            s.spawn(move || {
                let agent = market::shared_agent();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= dates.len() {
                        break;
                    }
                    let date = &dates[i];
                    let _ = tx.send((date.clone(), load_day(agent, date)));
                }
            });
        }
    });
    drop(tx);
    let mut days = AHashMap::with_capacity(dates.len());
    for (date, res) in rx {
        if let Some(rows) = res.with_context(|| format!("price history of {date}"))? {
            days.insert(date, rows);
        }
    }
    clean_old_days(dates);
    Ok(days)
}

/// One tradable item variant over the days of a `History`.
pub struct Entry {
    pub key: MarketKey,
    pub name: String,
    /// Precomputed display title matching `Entry::title()`.
    pub cached_title: String,
    pub category: Category,
    /// Game path, when warframe.market knows it.
    pub path: Option<String>,
    pub max_rank: Option<u64>,
    /// Inline daily arrays (`0..days_len`), avoiding 14,000 tiny `Vec` allocations.
    median: [Option<f32>; DAYS],
    volume: [u32; DAYS],
    days_len: u8,
}

fn format_title(name: &str, rank: Option<u64>, subtype: Option<&'static str>, max_rank: Option<u64>) -> String {
    match (rank, subtype, max_rank) {
        (_, Some(sub), _) => format!("{name} ({sub})"),
        (Some(r), None, Some(max)) if r >= max => format!("{name} (max rank)"),
        (Some(_), None, _) => format!("{name} (unranked)"),
        _ => name.to_owned(),
    }
}

impl Entry {
    #[inline]
    pub fn medians(&self) -> &[Option<f32>] {
        &self.median[..self.days_len as usize]
    }

    #[inline]
    pub fn volumes(&self) -> &[u32] {
        &self.volume[..self.days_len as usize]
    }

    /// Name with the rank or refinement when the item has variants.
    #[cfg(test)]
    pub fn title(&self) -> String {
        format_title(&self.name, self.key.rank, self.key.subtype, self.max_rank)
    }

    /// What it sold for on the last day with sales.
    pub fn price(&self) -> Option<f32> {
        self.medians().iter().rev().find_map(|&m| m)
    }

    pub fn last_volume(&self) -> u32 {
        self.volumes().last().copied().unwrap_or(0)
    }

    /// Mean completed sales per day over the last `SPAN` days.
    pub fn daily_sales(&self) -> f32 {
        let vol = self.volumes();
        let n = vol.len();
        let days = &vol[n.saturating_sub(SPAN)..];
        days.iter().sum::<u32>() as f32 / days.len().max(1) as f32
    }

    /// Sales-weighted mean of the daily medians over `days`, and the sales.
    fn mean(&self, days: std::ops::Range<usize>) -> Option<(f32, u32)> {
        let medians = self.medians();
        let volumes = self.volumes();
        let (mut sum, mut sales) = (0.0, 0);
        for d in days {
            if let (Some(Some(m)), Some(&v)) = (medians.get(d), volumes.get(d)) {
                sum += m * v as f32;
                sales += v;
            }
        }
        (sales > 0).then(|| (sum / sales as f32, sales))
    }

    /// The price now against `SPAN` days earlier, each a sales-weighted mean
    /// over `WINDOW` days, with the sales of the smaller window.
    pub fn change(&self) -> Option<Change> {
        let n = self.days_len as usize;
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

    pub(crate) fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0 => Self::PrimeSets,
            1 => Self::PrimeParts,
            2 => Self::Mods,
            3 => Self::Arcanes,
            4 => Self::Relics,
            5 => Self::Other,
            _ => return None,
        })
    }

    pub(crate) fn from_tags(tags: &[String]) -> Self {
        let has = |t: &str| tags.iter().any(|s| s == t);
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

pub(crate) struct ItemMeta {
    pub idx: u32,
    pub slug: String,
    pub name: String,
    pub category: Category,
    pub path: Option<String>,
    pub max_rank: Option<u64>,
}

/// Prices of every tradable item over the last `DAYS` days.
#[derive(Default)]
pub struct History {
    /// YYYY-MM-DD, oldest first.
    pub dates: Vec<String>,
    pub entries: Vec<Entry>,
    by_key: AHashMap<MarketKey, usize>,
    by_path: AHashMap<String, usize>,
}

impl History {
    /// Builds `History` and `PriceBook::stats` together in a single pass over the
    /// daily rows using packed `u64` keys (eliminating ~182,000 `String` clones
    /// and double-scanning 91,000 rows).
    pub(crate) fn from_parts_with_stats(
        meta: &AHashMap<String, ItemMeta>,
        window_dates: Vec<String>,
        days: &AHashMap<String, Vec<DayRow>>,
    ) -> (Self, AHashMap<u64, Price>) {
        // Track each present date along with its calendar `days_ago` relative to yesterday.
        let total_window = window_dates.len();
        let mut present: Vec<(String, u32)> = Vec::with_capacity(total_window);
        for (i, d) in window_dates.into_iter().enumerate() {
            if days.contains_key(&d) {
                let days_ago = (total_window - 1 - i) as u32;
                present.push((d, days_ago));
            }
        }
        let n = present.len().min(DAYS);
        let present = &present[present.len().saturating_sub(n)..];
        let dates: Vec<String> = present.iter().map(|(d, _)| d.clone()).collect();

        let mut entries: Vec<Entry> = Vec::with_capacity(7_000);
        let mut packed_to_entry: AHashMap<u64, usize> = AHashMap::with_capacity(7_000);
        let mut stats: AHashMap<u64, Price> = AHashMap::with_capacity(7_000);

        // Walk oldest -> newest so `stats.insert` keeps the latest day's median
        // with the exact calendar `days_ago`.
        for (day, (date, days_ago)) in present.iter().enumerate() {
            for row in &days[date] {
                let Some(m) = meta.get(&row.id) else { continue };
                let Some(subtype) = subtype_from_code(row.sub_code) else {
                    continue;
                };
                let packed = market::pack_variant(m.idx, row.rank, row.sub_code);
                if let Some(median) = row.median {
                    stats.insert(
                        packed,
                        Price {
                            sold_median: Some(f64::from(median)),
                            days_ago: *days_ago,
                        },
                    );
                }
                let i = *packed_to_entry.entry(packed).or_insert_with(|| {
                    let key = MarketKey {
                        slug: m.slug.clone(),
                        rank: row.rank,
                        subtype,
                    };
                    let cached_title = format_title(&m.name, key.rank, key.subtype, m.max_rank);
                    entries.push(Entry {
                        key,
                        name: m.name.clone(),
                        cached_title,
                        category: m.category,
                        path: m.path.clone(),
                        max_rank: m.max_rank,
                        median: [None; DAYS],
                        volume: [0; DAYS],
                        days_len: n as u8,
                    });
                    entries.len() - 1
                });
                let e = &mut entries[i];
                e.median[day] = row.median;
                e.volume[day] = row.volume;
            }
        }

        let mut by_key = AHashMap::with_capacity(entries.len());
        let mut by_path = AHashMap::with_capacity(entries.len() / 2);
        for (i, e) in entries.iter().enumerate() {
            by_key.insert(e.key.clone(), i);
            if let Some(p) = &e.path
                && e.key.rank.is_none()
                && e.key.subtype.is_none()
            {
                by_path.insert(p.clone(), i);
            }
        }

        (
            Self {
                dates,
                entries,
                by_key,
                by_path,
            },
            stats,
        )
    }

    pub(crate) fn write_bin(&self, w: &mut bincache::Writer) {
        w.len(self.dates.len());
        for d in &self.dates {
            w.str(d);
        }
        w.len(self.entries.len());
        for e in &self.entries {
            w.str(&e.key.slug);
            w.u8(e.key.rank.map_or(255, |r| r.min(254) as u8));
            w.u8(subtype_code(e.key.subtype).unwrap_or(0));
            w.str(&e.name);
            w.u8(e.category as u8);
            w.opt_str(e.path.as_deref());
            w.u8(e.max_rank.map_or(255, |r| r.min(254) as u8));
            for &m in e.medians() {
                w.opt_f32(m);
            }
            for &v in e.volumes() {
                w.u32(v);
            }
        }
    }

    pub(crate) fn read_bin(r: &mut bincache::Reader<'_>) -> Option<Self> {
        let n_dates = r.len()?;
        if n_dates > DAYS {
            return None;
        }
        let mut dates = Vec::with_capacity(n_dates);
        for _ in 0..n_dates {
            dates.push(r.string()?);
        }
        let n_entries = r.len()?;
        let mut entries = Vec::with_capacity(n_entries);
        let mut by_key = AHashMap::with_capacity(n_entries);
        let mut by_path = AHashMap::with_capacity(n_entries / 2);
        for i in 0..n_entries {
            let slug = r.string()?;
            let rank = match r.u8()? {
                255 => None,
                x => Some(u64::from(x)),
            };
            let subtype = subtype_from_code(r.u8()?)?;
            let name = r.string()?;
            let category = Category::from_u8(r.u8()?)?;
            let path = r.opt_string()?;
            let max_rank = match r.u8()? {
                255 => None,
                x => Some(u64::from(x)),
            };
            let mut median = [None; DAYS];
            for slot in &mut median[..n_dates] {
                *slot = r.opt_f32()?;
            }
            let mut volume = [0u32; DAYS];
            for slot in &mut volume[..n_dates] {
                *slot = r.u32()?;
            }
            let key = MarketKey {
                slug,
                rank,
                subtype,
            };
            let cached_title = format_title(&name, rank, subtype, max_rank);
            by_key.insert(key.clone(), i);
            if let Some(p) = &path
                && rank.is_none()
                && subtype.is_none()
            {
                by_path.insert(p.clone(), i);
            }
            entries.push(Entry {
                key,
                name,
                cached_title,
                category,
                path,
                max_rank,
                median,
                volume,
                days_len: n_dates as u8,
            });
        }
        Some(Self {
            dates,
            entries,
            by_key,
            by_path,
        })
    }

    /// Loads the cached days and downloads the missing ones.
    #[allow(dead_code)]
    pub fn load() -> Result<Self> {
        Ok(market::load_bundle(false)?.1)
    }

    /// The entry of an item variant. Partly ranked mods fall back to unranked
    /// with zero heap allocations.
    pub fn find(&self, key: &MarketKey) -> Option<usize> {
        if let Some(&i) = self.by_key.get(key) {
            return Some(i);
        }
        if let Some(r) = key.rank
            && r != 0
        {
            let unranked = MarketKeyRef::new(&key.slug, Some(0), key.subtype);
            return self.by_key.get(unranked.as_dyn()).copied();
        }
        None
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
        let stem = name
            .strip_suffix(".bin")
            .or_else(|| name.strip_suffix(".json"));
        if !stem.is_some_and(|s| keep.iter().any(|d| d == s)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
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
    out.sort_unstable_by(|a, b| b.1.ratio().total_cmp(&a.1.ratio()));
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
            let vol = e.volumes();
            let n = vol.len();
            if n < 4 {
                return None;
            }
            let sales = vol[n - 1];
            if sales < 10 {
                return None;
            }
            let usual = vol[..n - 1].iter().sum::<u32>() as f32 / (n - 1) as f32;
            (sales as f32 >= usual * 2.0).then_some(Spike {
                entry: i,
                sales,
                usual,
            })
        })
        .collect();
    out.sort_unstable_by(|a, b| {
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
            let mut parts = Vec::with_capacity(def.parts.len() + 1);
            parts.push((h.by_path(&def.blueprint)?, 1));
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
    out.sort_unstable_by(|a, b| b.gain().abs().total_cmp(&a.gain().abs()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(median: &[Option<f32>], volume: &[u32]) -> Entry {
        let mut m = [None; DAYS];
        let mut v = [0u32; DAYS];
        let n = median.len().min(DAYS);
        m[..n].copy_from_slice(&median[..n]);
        v[..n].copy_from_slice(&volume[..n]);
        Entry {
            key: MarketKey {
                slug: "x".into(),
                rank: None,
                subtype: None,
            },
            name: "X".into(),
            cached_title: "X".into(),
            category: Category::Other,
            path: None,
            max_rank: None,
            median: m,
            volume: v,
            days_len: n as u8,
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

    #[test]
    fn compact_streaming_filters_closed_and_stars() {
        let raw = br#"{
            "Item A": [
                {"item_id": "id1", "order_type": "sell", "volume": 100, "median": 5.0},
                {"item_id": "id1", "order_type": "closed", "volume": 12, "median": 20.5},
                {"item_id": "id1", "order_type": "closed", "volume": 3, "median": 99.0, "cyan_stars": 2},
                {"item_id": "id2", "order_type": "closed", "mod_rank": 5, "subtype": "radiant", "volume": 7, "median": 42.0}
            ]
        }"#;
        let rows = compact(raw).unwrap();
        assert_eq!(rows.len(), 2);
        let r1 = rows.iter().find(|r| r.id == "id1").unwrap();
        assert_eq!(r1.median, Some(20.5));
        assert_eq!(r1.volume, 12);
        assert_eq!(r1.sub_code, 0);
        let r2 = rows.iter().find(|r| r.id == "id2").unwrap();
        assert_eq!(r2.rank, Some(5));
        assert_eq!(subtype_from_code(r2.sub_code), Some(Some("radiant")));
    }

    #[test]
    fn find_falls_back_to_unranked_without_alloc() {
        let mut meta = AHashMap::new();
        meta.insert(
            "id1".to_owned(),
            ItemMeta {
                idx: 0,
                slug: "primed_flow".to_owned(),
                name: "Primed Flow".to_owned(),
                category: Category::Mods,
                path: None,
                max_rank: Some(10),
            },
        );
        let mut days = AHashMap::new();
        days.insert(
            "2026-12-10".to_owned(),
            vec![DayRow {
                id: "id1".to_owned(),
                rank: Some(0),
                sub_code: 0,
                median: Some(35.0),
                volume: 10,
            }],
        );
        let (h, stats) = History::from_parts_with_stats(&meta, vec!["2026-12-10".into()], &days);
        assert_eq!(stats.len(), 1);
        let partial = MarketKey {
            slug: "primed_flow".into(),
            rank: Some(4),
            subtype: None,
        };
        assert_eq!(h.find(&partial), Some(0));
    }

    /// Prints what the Market tab would show: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "downloads two weeks of prices"]
    fn saved_history() {
        let h = History::load().unwrap();
        println!("days {:?}, entries {}", h.dates, h.entries.len());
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
