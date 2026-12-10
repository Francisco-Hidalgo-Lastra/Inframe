//! Prices from warframe.market.
//!
//! Table prices come from relics.run, which publishes warframe.market's
//! statistics for every item once a day in one file. That avoids thousands of
//! rate-limited requests. The cheapest current sellers of one item come from the
//! warframe.market API, on demand.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

const ITEMS_URL: &str = "https://api.warframe.market/v2/items";
const DUMP_URL: &str = "https://relics.run/history/price_history_";
const USER_AGENT: &str = "inframe";

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("market")
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into()
}

/// The body of a GET, or `None` on 404.
pub fn download(agent: &ureq::Agent, url: &str) -> Result<Option<Vec<u8>>> {
    let mut resp = agent
        .get(url)
        .header("Language", "en")
        .header("Platform", "pc")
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
    pub id: String,
    pub slug: String,
    pub ducats: Option<u64>,
    pub max_rank: Option<u64>,
    pub vaulted: bool,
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
    cyan_stars: Option<u64>,
    #[serde(default)]
    amber_stars: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Price {
    /// Median of yesterday's completed trades.
    pub sold_median: Option<f64>,
    pub sold_volume: u64,
    /// Lowest sell order seen yesterday.
    pub sell_min: Option<f64>,
}

impl Price {
    /// The single number shown in tables: what the item sold for, or failing
    /// that, the cheapest listing. The listing median is no fallback: it is
    /// weighted by quantity, so one seller with thousands of copies skews it.
    pub fn value(&self) -> Option<f64> {
        self.sold_median.or(self.sell_min)
    }
}

/// Prices keyed by warframe.market item id, then by rank and subtype.
#[derive(Default)]
pub struct PriceBook {
    by_path: HashMap<String, MarketItem>,
    stats: HashMap<(String, Option<u64>, Option<String>), Price>,
}

impl PriceBook {
    pub fn load(refresh: bool) -> Result<Self> {
        let agent = agent();
        std::fs::create_dir_all(cache_dir())?;

        // The item list changes only with game updates; refresh it daily.
        let items_path = cache_dir().join("items.json");
        let stale = std::fs::metadata(&items_path)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86_400))
            .unwrap_or(true);
        if (refresh || stale)
            && let Some(bytes) = download(&agent, ITEMS_URL)?
        {
            std::fs::write(&items_path, bytes)?;
        }
        let items: Value = serde_json::from_slice(
            &std::fs::read(&items_path).context("no warframe.market item list")?,
        )?;
        let mut by_path = HashMap::new();
        for it in items["data"].as_array().into_iter().flatten() {
            let (Some(path), Some(id), Some(slug)) = (
                it["gameRef"].as_str(),
                it["id"].as_str(),
                it["slug"].as_str(),
            ) else {
                continue;
            };
            by_path.insert(
                path.to_owned(),
                MarketItem {
                    id: id.to_owned(),
                    slug: slug.to_owned(),
                    ducats: it["ducats"].as_u64(),
                    max_rank: it["maxRank"].as_u64(),
                    vaulted: it["vaulted"].as_bool().unwrap_or(false),
                },
            );
        }

        // Yesterday's dump appears some time after midnight UTC, so walk back.
        let mut found = None;
        for back in 1..=4 {
            let date = civil_date(today() - back);
            let path = cache_dir().join(format!("prices-{date}.json"));
            if path.exists() {
                found = Some((date, path));
                break;
            }
            if let Some(bytes) = download(&agent, &dump_url(&date))? {
                std::fs::write(&path, bytes)?;
                found = Some((date, path));
                break;
            }
        }
        let (date, path) = found.context("no recent price file on relics.run")?;
        clean_old_dumps(&date);

        let dump: HashMap<String, Vec<RawStat>> =
            serde_json::from_slice(&std::fs::read(&path)?).context("price file is not valid")?;
        let mut stats: HashMap<(String, Option<u64>, Option<String>), Price> = HashMap::new();
        for s in dump.into_values().flatten() {
            // Ayatan sculptures list socketed variants too; keep the empty ones.
            if s.cyan_stars.unwrap_or(0) > 0 || s.amber_stars.unwrap_or(0) > 0 {
                continue;
            }
            let p = stats
                .entry((s.item_id, s.mod_rank, s.subtype))
                .or_default();
            match s.order_type.as_str() {
                "closed" if p.sold_median.is_none() => {
                    p.sold_median = Some(s.median);
                    p.sold_volume = s.volume as u64;
                }
                "sell" if p.sell_min.is_none() => {
                    p.sell_min = Some(s.min_price);
                }
                _ => {}
            }
        }
        Ok(Self {
            by_path,
            stats,
        })
    }

    pub fn item(&self, path: &str) -> Option<&MarketItem> {
        self.by_path.get(path)
    }

    /// Price for an item path. `rank` picks the mod or arcane rank, `subtype`
    /// the relic refinement ("intact", "radiant", ...).
    pub fn price(&self, path: &str, rank: Option<u64>, subtype: Option<&str>) -> Option<Price> {
        let item = self.by_path.get(path)?;
        let sub = subtype.map(str::to_owned);
        let lookup = |r: Option<u64>| self.stats.get(&(item.id.clone(), r, sub.clone())).copied();
        match item.max_rank {
            // Partly ranked mods sell like unranked ones.
            Some(max) => {
                let r = rank.unwrap_or(0);
                lookup(Some(if r >= max { max } else { 0 })).or_else(|| lookup(Some(0)))
            }
            None => lookup(None),
        }
    }
}

fn clean_old_dumps(keep: &str) {
    let Ok(entries) = std::fs::read_dir(cache_dir()) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("prices-") && name != format!("prices-{keep}.json") {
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

fn parse_orders(v: &Value) -> Vec<Order> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|o| Order {
            user: o["user"]["ingameName"].as_str().unwrap_or("?").to_owned(),
            platinum: o["platinum"].as_u64().unwrap_or(0),
            quantity: o["quantity"].as_u64().unwrap_or(1),
            status: o["user"]["status"].as_str().unwrap_or("").to_owned(),
        })
        .collect()
}

/// The best sell and buy orders from players who are online right now. The
/// API returns up to 5 of each.
pub fn live_orders(slug: &str, rank: Option<u64>, subtype: Option<&str>) -> Result<LiveOrders> {
    let mut url = format!("https://api.warframe.market/v2/orders/item/{slug}/top");
    let mut sep = '?';
    if let Some(r) = rank {
        url.push_str(&format!("{sep}rank={r}"));
        sep = '&';
    }
    if let Some(s) = subtype {
        url.push_str(&format!("{sep}subtype={s}"));
    }
    let body = download(&agent(), &url)?.context("item not found on warframe.market")?;
    let v: Value = serde_json::from_slice(&body)?;
    let mut sell = parse_orders(&v["data"]["sell"]);
    let mut buy = parse_orders(&v["data"]["buy"]);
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
