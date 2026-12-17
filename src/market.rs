//! Prices from warframe.market.
//!
//! Table prices come from relics.run, which publishes warframe.market's
//! statistics for every item once a day in one file. That avoids thousands of
//! rate-limited requests. Only completed sales count: the file's listing and
//! bid statistics include players who are offline. The cheapest sellers online
//! now come from the warframe.market API, on demand.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ahash::AHashMap;
use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::bincache;
use crate::trends::{self, Category, History, ItemMeta};

const ITEMS_URL: &str = "https://api.warframe.market/v2/items";
const DUMP_URL: &str = "https://relics.run/history/price_history_";
const USER_AGENT: &str = "inframe";

const BUNDLE_MAGIC: &[u8; 4] = b"IFMB";
const BUNDLE_VERSION: u32 = 1;

static MARKET_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static ITEMS_LOCK: Mutex<()> = Mutex::new(());

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("market")
}

/// Reads `items.json` from the cache, downloading it if missing, if `force_refresh`
/// is true, or if `refresh_if_stale` is true and the cached copy is older than 24h.
/// Serializes concurrent callers so `load_bundle` and `wfm::ItemIndex::load` never
/// double-download or race on partial writes.
pub fn read_items_bytes(refresh_if_stale: bool, force_refresh: bool) -> Result<Vec<u8>> {
    let dir = cache_dir();
    let items_path = dir.join("items.json");
    let is_stale = |path: &PathBuf| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86_400))
            .unwrap_or(true)
    };
    if !force_refresh && (!refresh_if_stale || !is_stale(&items_path))
        && let Ok(bytes) = std::fs::read(&items_path)
    {
        return Ok(bytes);
    }
    let _guard = ITEMS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !force_refresh && (!refresh_if_stale || !is_stale(&items_path))
        && let Ok(bytes) = std::fs::read(&items_path)
    {
        return Ok(bytes);
    }
    if let Some(bytes) = download(shared_agent(), ITEMS_URL)? {
        bincache::write_atomic(&items_path, &bytes);
        return Ok(bytes);
    }
    std::fs::read(&items_path).context("no warframe.market item list")
}

pub fn shared_agent() -> &'static ureq::Agent {
    MARKET_AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .build()
            .into()
    })
}

/// The body of a GET, or `None` on 404.
pub fn download(agent: &ureq::Agent, url: &str) -> Result<Option<Vec<u8>>> {
    let mut resp = agent
        .get(url)
        .header("Language", "en")
        .header("Platform", "pc")
        .header("Crossplay", "true")
        .call()
        .with_context(|| format!("GET {url}"))?;
    match resp.status().as_u16() {
        200 => Ok(Some(
            resp.body_mut().with_config().limit(64 << 20).read_to_vec()?,
        )),
        404 => Ok(None),
        s => bail!("{url} answered {s}"),
    }
}

/// UTC calendar date `days` days after 1970-01-01, as YYYY-MM-DD.
pub fn civil_date(days: i64) -> String {
    // Howard Hinnant's days_from_civil inverse.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01, UTC.
pub fn today() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (secs / 86_400) as i64
}

/// URL of relics.run's statistics file for one day.
pub fn dump_url(date: &str) -> String {
    format!("{DUMP_URL}{date}.json")
}

#[derive(Clone, Debug)]
pub struct MarketItem {
    /// Compact integer id used to key `PriceBook::stats` without heap allocations.
    idx: u32,
    pub slug: String,
    pub ducats: Option<u64>,
    pub max_rank: Option<u64>,
    pub vaulted: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Price {
    /// Median of the completed trades on the last day the item sold, within
    /// the last two weeks.
    pub sold_median: Option<f64>,
    /// Days between that day and yesterday.
    pub days_ago: u32,
}

impl Price {
    /// The single number shown in tables: what the item last sold for.
    /// Listings are no fallback, since most of them come from players who
    /// are offline.
    pub fn value(&self) -> Option<f64> {
        self.sold_median
    }
}

#[inline]
pub(crate) fn pack_variant(item_idx: u32, rank: Option<u64>, sub_code: u8) -> u64 {
    let r = rank.map_or(255u8, |x| x.min(254) as u8);
    (u64::from(item_idx) << 16) | (u64::from(r) << 8) | u64::from(sub_code)
}

/// Prices keyed by compact `(item_idx, rank, subtype)` packed into a `u64`.
#[derive(Default)]
pub struct PriceBook {
    by_path: AHashMap<String, MarketItem>,
    stats: AHashMap<u64, Price>,
}

#[derive(Deserialize)]
struct RawItemsResp {
    #[serde(default)]
    data: Vec<RawMarketItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMarketItem {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    game_ref: Option<String>,
    #[serde(default)]
    ducats: Option<u64>,
    #[serde(default)]
    max_rank: Option<u64>,
    #[serde(default)]
    vaulted: bool,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    i18n: Option<RawI18n>,
}

#[derive(Deserialize)]
struct RawI18n {
    #[serde(default)]
    en: Option<RawEn>,
}

#[derive(Deserialize)]
struct RawEn {
    #[serde(default)]
    name: Option<String>,
}

impl PriceBook {
    #[allow(dead_code)]
    pub fn load(refresh: bool) -> Result<Self> {
        Ok(load_bundle(refresh)?.0)
    }

    pub fn item(&self, path: &str) -> Option<&MarketItem> {
        self.by_path.get(path)
    }

    /// Price for an already-resolved `MarketItem`, avoiding a second `by_path` hash lookup.
    #[inline]
    pub fn price_for(&self, item: &MarketItem, rank: Option<u64>, subtype: Option<&str>) -> Option<Price> {
        let sub_code = trends::subtype_code(subtype)?;
        let lookup = |r: Option<u64>| self.stats.get(&pack_variant(item.idx, r, sub_code)).copied();
        match item.max_rank {
            // Partly ranked mods sell like unranked ones.
            Some(max) => {
                let r = rank.unwrap_or(0);
                let primary = if r >= max { max } else { 0 };
                lookup(Some(primary)).or_else(|| if primary != 0 { lookup(Some(0)) } else { None })
            }
            None => lookup(None),
        }
    }

    /// Price for an item path. `rank` picks the mod or arcane rank, `subtype`
    /// the relic refinement ("intact", "radiant", ...). Zero heap allocations.
    pub fn price(&self, path: &str, rank: Option<u64>, subtype: Option<&str>) -> Option<Price> {
        let item = self.by_path.get(path)?;
        self.price_for(item, rank, subtype)
    }

    /// Price for an exact rank without falling back to rank 0.
    pub fn price_exact_rank(
        &self,
        path: &str,
        rank: Option<u64>,
        subtype: Option<&str>,
    ) -> Option<Price> {
        let item = self.by_path.get(path)?;
        let sub_code = trends::subtype_code(subtype)?;
        self.stats.get(&pack_variant(item.idx, rank, sub_code)).copied()
    }

    fn write_bin(&self, w: &mut bincache::Writer) {
        w.len(self.by_path.len());
        for (path, it) in &self.by_path {
            w.str(path);
            w.u32(it.idx);
            w.str(&it.slug);
            w.opt_u64(it.ducats);
            w.opt_u64(it.max_rank);
            w.bool(it.vaulted);
        }
        w.len(self.stats.len());
        for (&k, p) in &self.stats {
            w.u64(k);
            w.f32(p.sold_median.unwrap_or(0.0) as f32);
            w.u32(p.days_ago);
        }
    }

    fn read_bin(r: &mut bincache::Reader<'_>) -> Option<Self> {
        let n_items = r.len()?;
        let mut by_path = AHashMap::with_capacity(n_items);
        for _ in 0..n_items {
            let path = r.string()?;
            let idx = r.u32()?;
            let slug = r.string()?;
            let ducats = r.opt_u64()?;
            let max_rank = r.opt_u64()?;
            let vaulted = r.bool()?;
            by_path.insert(
                path,
                MarketItem {
                    idx,
                    slug,
                    ducats,
                    max_rank,
                    vaulted,
                },
            );
        }
        let n_stats = r.len()?;
        let mut stats = AHashMap::with_capacity(n_stats);
        for _ in 0..n_stats {
            let k = r.u64()?;
            let median = f64::from(r.f32()?);
            let days_ago = r.u32()?;
            stats.insert(
                k,
                Price {
                    sold_median: Some(median),
                    days_ago,
                },
            );
        }
        Some(Self { by_path, stats })
    }
}

fn bundle_cache_path() -> PathBuf {
    cache_dir().join("market_bundle.bin")
}

fn load_bundle_bin(expected_today: i64, expected_items_fp: u64) -> Option<(PriceBook, History)> {
    let path = bundle_cache_path();
    let mut head = [0u8; 24];
    head[0..4].copy_from_slice(BUNDLE_MAGIC);
    head[4..8].copy_from_slice(&BUNDLE_VERSION.to_le_bytes());
    head[8..16].copy_from_slice(&(expected_today as u64).to_le_bytes());
    head[16..24].copy_from_slice(&expected_items_fp.to_le_bytes());
    let bytes = bincache::read_if_header(&path, &head)?;
    let mut r = bincache::Reader::new(&bytes);
    r.take(24)?;
    let complete = r.bool()?;
    if !complete {
        // Yesterday's dump wasn't published yet when cached; retry after 30 min.
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|e| e < Duration::from_secs(1800));
        if !fresh {
            return None;
        }
    }
    let book = PriceBook::read_bin(&mut r)?;
    let history = History::read_bin(&mut r)?;
    r.is_eof().then_some((book, history))
}

fn save_bundle_bin(today_day: i64, items_fp: u64, book: &PriceBook, history: &History) {
    let mut w = bincache::Writer::with_capacity(1 << 20);
    for &b in BUNDLE_MAGIC {
        w.u8(b);
    }
    w.u32(BUNDLE_VERSION);
    w.u64(today_day as u64);
    w.u64(items_fp);
    w.bool(history.dates.len() >= trends::DAYS);
    book.write_bin(&mut w);
    history.write_bin(&mut w);
    bincache::write_atomic(&bundle_cache_path(), &w.into_bytes());
}

/// Loads BOTH `PriceBook` and `History` in a single pass (reading `items.json`
/// and the 14 daily history files once, or directly from `market_bundle.bin`).
pub fn load_bundle(refresh: bool) -> Result<(PriceBook, History)> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;

    let items_path = dir.join("items.json");
    let items_stale = std::fs::metadata(&items_path)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86_400))
        .unwrap_or(true);
    let today_day = today();

    // Fast path: when items.json is fresh and not forcing refresh, check market_bundle.bin
    // before touching the network or daily files.
    if !refresh && !items_stale {
        let items_fp = bincache::fingerprint(std::slice::from_ref(&items_path));
        if let Some(bundle) = load_bundle_bin(today_day, items_fp) {
            return Ok(bundle);
        }
    }

    let dates = trends::window(today_day);

    // Overlap downloading/parsing items.json with loading/downloading the 14 daily files.
    let (raw_items, days) = std::thread::scope(|s| {
        let t_days = s.spawn(|| trends::load_days(&dates));
        let items_res = (|| -> Result<RawItemsResp> {
            let bytes = read_items_bytes(true, refresh)?;
            serde_json::from_slice(&bytes).context("parse warframe.market items.json")
        })();
        (items_res, t_days.join().unwrap())
    });
    let raw_items = raw_items?;
    let days = days?;
    let items_fp = bincache::fingerprint(std::slice::from_ref(&items_path));

    let mut by_path: AHashMap<String, MarketItem> = AHashMap::with_capacity(raw_items.data.len());
    let mut meta: AHashMap<String, ItemMeta> = AHashMap::with_capacity(raw_items.data.len());

    for (i, it) in raw_items.data.into_iter().enumerate() {
        let (Some(id), Some(slug)) = (it.id, it.slug) else {
            continue;
        };
        let idx = i as u32;
        if let Some(path) = &it.game_ref {
            by_path.insert(
                path.clone(),
                MarketItem {
                    idx,
                    slug: slug.clone(),
                    ducats: it.ducats,
                    max_rank: it.max_rank,
                    vaulted: it.vaulted,
                },
            );
        }
        let name = it
            .i18n
            .and_then(|l| l.en)
            .and_then(|e| e.name)
            .unwrap_or_else(|| slug.clone());
        meta.insert(
            id,
            ItemMeta {
                idx,
                slug,
                name,
                category: Category::from_tags(&it.tags),
                path: it.game_ref,
                max_rank: it.max_rank,
            },
        );
    }

    let (history, stats) = History::from_parts_with_stats(&meta, dates, &days);
    let book = PriceBook { by_path, stats };
    clean_old_dumps();
    save_bundle_bin(today_day, items_fp, &book, &history);
    Ok((book, history))
}

/// Removes the full daily files earlier versions kept. The price history
/// holds what is needed from them.
fn clean_old_dumps() {
    let Ok(entries) = std::fs::read_dir(cache_dir()) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with("prices-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[derive(Clone, Debug)]
pub struct Order {
    pub user: String,
    pub platinum: u64,
    pub quantity: u64,
    pub status: String,
}

/// The best orders of one item from players who are online right now.
#[derive(Clone, Debug, Default)]
pub struct LiveOrders {
    /// Cheapest first.
    pub sell: Vec<Order>,
    /// Highest bid first.
    pub buy: Vec<Order>,
}

#[derive(Deserialize)]
struct RawLiveResp {
    #[serde(default)]
    data: RawLiveData,
}

#[derive(Deserialize, Default)]
struct RawLiveData {
    #[serde(default)]
    sell: Vec<RawOrder>,
    #[serde(default)]
    buy: Vec<RawOrder>,
}

#[derive(Deserialize)]
struct RawOrder {
    #[serde(default)]
    platinum: u64,
    #[serde(default = "default_one")]
    quantity: u64,
    #[serde(default)]
    user: RawUser,
}

#[derive(Deserialize, Default)]
struct RawUser {
    #[serde(rename = "ingameName", default)]
    ingame_name: Option<String>,
    #[serde(default)]
    status: String,
}

fn default_one() -> u64 {
    1
}

fn into_orders(raw: Vec<RawOrder>) -> Vec<Order> {
    raw.into_iter()
        .map(|o| Order {
            user: o.user.ingame_name.unwrap_or_else(|| "?".to_owned()),
            platinum: o.platinum,
            quantity: o.quantity,
            status: o.user.status,
        })
        .collect()
}

/// The best sell and buy orders from players who are online right now. The
/// API returns up to 5 of each.
pub fn live_orders(slug: &str, rank: Option<u64>, subtype: Option<&str>) -> Result<LiveOrders> {
    let mut url = format!("https://api.warframe.market/v2/orders/item/{slug}/top");
    let mut sep = '?';
    if let Some(r) = rank {
        use std::fmt::Write;
        let _ = write!(url, "{sep}rank={r}");
        sep = '&';
    }
    if let Some(s) = subtype {
        use std::fmt::Write;
        let _ = write!(url, "{sep}subtype={s}");
    }
    crate::wfm::pace();
    let body = download(shared_agent(), &url)?.context("item not found on warframe.market")?;
    let v: RawLiveResp = serde_json::from_slice(&body)?;
    let mut sell = into_orders(v.data.sell);
    let mut buy = into_orders(v.data.buy);
    // Players in game first, then the best price.
    sell.sort_by_key(|o| (o.status != "ingame", o.platinum));
    buy.sort_by_key(|o| (o.status != "ingame", std::cmp::Reverse(o.platinum)));
    Ok(LiveOrders { sell, buy })
}

pub fn item_url(slug: &str) -> String {
    format!("https://warframe.market/items/{slug}")
}

#[cfg(test)]
mod tests {
    use super::civil_date;

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20_796), "2026-12-09");
        assert_eq!(civil_date(11_016), "2000-02-29");
    }
}
