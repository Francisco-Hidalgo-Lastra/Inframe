//! Data the tabs show, derived from the inventory, the item catalog and prices.

use std::borrow::Borrow;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ahash::AHashMap;

use crate::catalog::{Catalog, Rarity, Refinement, pretty_path};
use crate::inventory::{Inventory, Row};
use crate::market::{Price, PriceBook};
use crate::world::Tier;

/// What warframe.market needs to identify one inventory row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketKey {
    pub slug: String,
    pub rank: Option<u64>,
    pub subtype: Option<&'static str>,
}

impl Hash for MarketKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slug.as_str().hash(state);
        self.rank.hash(state);
        self.subtype.hash(state);
    }
}

/// Borrowed lookup trait for `AHashMap<MarketKey, _>` without allocating a `String`.
pub trait MarketKeyLike {
    fn slug(&self) -> &str;
    fn rank(&self) -> Option<u64>;
    fn subtype(&self) -> Option<&'static str>;
}

impl MarketKeyLike for MarketKey {
    #[inline]
    fn slug(&self) -> &str {
        &self.slug
    }
    #[inline]
    fn rank(&self) -> Option<u64> {
        self.rank
    }
    #[inline]
    fn subtype(&self) -> Option<&'static str> {
        self.subtype
    }
}

impl<'a> Borrow<dyn MarketKeyLike + 'a> for MarketKey {
    #[inline]
    fn borrow(&self) -> &(dyn MarketKeyLike + 'a) {
        self
    }
}

impl PartialEq for dyn MarketKeyLike + '_ {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.slug() == other.slug() && self.rank() == other.rank() && self.subtype() == other.subtype()
    }
}

impl Eq for dyn MarketKeyLike + '_ {}

impl Hash for dyn MarketKeyLike + '_ {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slug().hash(state);
        self.rank().hash(state);
        self.subtype().hash(state);
    }
}

/// Stack-allocated borrowed `MarketKey` for zero-allocation map lookups.
pub struct MarketKeyRef<'a> {
    slug: &'a str,
    rank: Option<u64>,
    subtype: Option<&'static str>,
}

impl<'a> MarketKeyRef<'a> {
    #[inline]
    pub const fn new(slug: &'a str, rank: Option<u64>, subtype: Option<&'static str>) -> Self {
        Self { slug, rank, subtype }
    }

    #[inline]
    pub fn as_dyn(&self) -> &(dyn MarketKeyLike + 'a) {
        self
    }
}

impl MarketKeyLike for MarketKeyRef<'_> {
    #[inline]
    fn slug(&self) -> &str {
        self.slug
    }
    #[inline]
    fn rank(&self) -> Option<u64> {
        self.rank
    }
    #[inline]
    fn subtype(&self) -> Option<&'static str> {
        self.subtype
    }
}

#[derive(Clone)]
pub struct Item {
    pub row: Row,
    pub price: Option<Price>,
    pub market: Option<MarketKey>,
}

impl Item {
    pub fn unit_value(&self) -> Option<f64> {
        self.price.and_then(|p| p.value())
    }

    pub fn total_value(&self) -> Option<f64> {
        self.unit_value().map(|v| v * self.row.count as f64)
    }
}

pub struct Drop {
    pub path: String,
    pub name: String,
    pub rarity: Rarity,
    pub count: u64,
    /// Chance in percent for each refinement, in `Refinement::ALL` order.
    pub chance: [f64; 4],
    pub price: Option<Price>,
    pub owned: u64,
}

pub struct RelicGroup {
    /// "Lith C4"
    pub title: String,
    pub era: String,
    pub vaulted: bool,
    /// Owned copies per refinement, in `Refinement::ALL` order.
    pub owned: [u64; 4],
    /// Average platinum value of one run, per refinement.
    pub ev: [f64; 4],
    /// Market price of one intact relic.
    pub price: Option<Price>,
    pub drops: Vec<Drop>,
    pub slug: Option<String>,
}

impl RelicGroup {
    pub fn total_owned(&self) -> u64 {
        self.owned.iter().sum()
    }

    /// Value of the best refinement the player owns.
    pub fn best_owned_ev(&self) -> f64 {
        (0..4)
            .filter(|&i| self.owned[i] > 0)
            .map(|i| self.ev[i])
            .fold(0.0, f64::max)
    }

    /// Market price of one intact relic.
    pub fn intact_price(&self) -> Option<f64> {
        self.price.and_then(|p| p.value())
    }
}

pub struct SetPart {
    /// Tradable path, also the one relics drop.
    pub path: String,
    pub name: String,
    pub needed: u64,
    /// Unbuilt copies, the only ones you can trade.
    pub owned: u64,
    /// Copies already built into a component. They don't count toward sets.
    pub built: u64,
    pub price: Option<Price>,
    /// warframe.market slug, when the market lists the part.
    pub slug: Option<String>,
}

impl SetPart {
    pub fn missing(&self) -> u64 {
        self.needed.saturating_sub(self.owned)
    }
}

pub struct PrimeSet {
    /// "Ash Prime"
    pub name: String,
    pub kind: &'static str,
    pub parts: Vec<SetPart>,
    /// Full sets the parts make.
    pub complete: u64,
    pub price: Option<Price>,
    pub slug: Option<String>,
    pub vaulted: bool,
    /// Game path of the finished item's picture.
    pub icon: Option<String>,
}

impl PrimeSet {
    pub fn parts_needed(&self) -> u64 {
        self.parts.iter().map(|p| p.needed).sum()
    }

    /// Parts held toward the next set, capped at what one set takes.
    pub fn parts_held(&self) -> u64 {
        self.parts
            .iter()
            .map(|p| p.owned.saturating_sub(self.complete * p.needed).min(p.needed))
            .sum()
    }

    /// Market price of the parts the next set still lacks, when all are priced.
    pub fn missing_cost(&self) -> Option<f64> {
        self.parts
            .iter()
            .map(|p| {
                let short = (p.needed * (self.complete + 1)).saturating_sub(p.owned);
                if short == 0 {
                    Some(0.0)
                } else {
                    p.price.and_then(|x| x.value()).map(|v| v * short as f64)
                }
            })
            .sum()
    }
}

/// Precomputed aggregates so the banner, Stats tab, and World tab never rescan
/// thousands of items per frame.
pub struct ModelStats {
    pub tradable_entries: u64,
    pub tradable_total_value: f64,
    pub category_values: Vec<(&'static str, f64)>,
    pub prime_parts_ducats: u64,
    pub total_relics_owned: u64,
    pub relics_ev: f64,
    pub relics_by_tier: [u64; 6],
    pub complete_sets: u64,
    pub incomplete_sets: u64,
    pub complete_set_value: f64,
}

pub struct Model {
    pub items: Vec<Item>,
    pub relics: Vec<RelicGroup>,
    /// Prime sets with at least one part owned.
    pub sets: Vec<PrimeSet>,
    /// For each relic reward, the relics that drop it (shared with `Catalog`).
    pub drops_from: Arc<AHashMap<String, Vec<(String, Rarity)>>>,
    /// Total owned quantity per game path for O(1) lookups in detail panels & rewards.
    pub owned_by_path: AHashMap<String, u64>,
    pub stats: ModelStats,
}

impl Model {
    pub fn new(inv: &Inventory, cat: &Catalog, prices: Option<&PriceBook>) -> Self {
        let mut owned: AHashMap<&str, u64> = AHashMap::with_capacity(inv.rows.len());
        for r in &inv.rows {
            *owned.entry(r.path.as_str()).or_default() += r.count;
        }

        let mut items = Vec::with_capacity(inv.rows.len());
        let mut tradable_entries = 0u64;
        let mut prime_parts_ducats = 0u64;
        let mut cat_values: AHashMap<&'static str, f64> = AHashMap::with_capacity(32);
        let mut groups: AHashMap<&str, RelicGroup> = AHashMap::with_capacity(256);
        let mut drop_cache: AHashMap<&str, (String, Option<Price>, u64)> =
            AHashMap::with_capacity(512);

        for row in &inv.rows {
            let relic = if row.category == "Relics" {
                cat.relic(&row.path)
            } else {
                None
            };
            let (path, rank, subtype) = match relic {
                Some(r) => (r.base.as_str(), None, Some(r.refinement.subtype())),
                None => (row.path.as_str(), row.rank, None),
            };
            let mitem = prices.and_then(|p| p.item(path));
            let mut cloned_row = row.clone();
            if cloned_row.category == "Arcanes" {
                // warframe.market knows every arcane's max rank; the export misses a few.
                cloned_row.max_rank = mitem.and_then(|m| m.max_rank).or(cloned_row.max_rank);
            }
            let price = mitem.and_then(|m| prices?.price_for(m, rank, subtype));
            let market = mitem.map(|m| MarketKey {
                slug: m.slug.clone(),
                rank: m.max_rank.map(|max| rank.unwrap_or(0).min(max)),
                subtype,
            });
            if cloned_row.tradable {
                tradable_entries += 1;
                if let Some(v) = price.and_then(|p| p.value()) {
                    *cat_values.entry(cloned_row.category).or_insert(0.0) +=
                        v * cloned_row.count as f64;
                }
            }
            if cloned_row.category == "Prime parts"
                && let Some(d) = cat
                    .ducats(&cloned_row.path)
                    .or_else(|| mitem.and_then(|m| m.ducats))
            {
                prime_parts_ducats += d * cloned_row.count;
            }
            if let Some(info) = relic {
                let g = groups.entry(info.base.as_str()).or_insert_with(|| RelicGroup {
                    title: info.title.clone(),
                    era: info.era.clone(),
                    vaulted: mitem.map(|m| m.vaulted).unwrap_or(info.vaulted),
                    owned: [0; 4],
                    ev: [0.0; 4],
                    price: mitem.and_then(|m| prices?.price_for(m, None, Some("intact"))),
                    drops: drops(cat, prices, &info.manifest, &owned, &mut drop_cache),
                    slug: mitem.map(|m| m.slug.clone()),
                });
                g.owned[info.refinement.index()] += row.count;
            }
            items.push(Item {
                row: cloned_row,
                price,
                market,
            });
        }

        let mut category_values: Vec<(&'static str, f64)> = cat_values.into_iter().collect();
        category_values.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let tradable_total_value: f64 = category_values.iter().map(|(_, v)| v).sum();

        let mut relics: Vec<RelicGroup> = groups.into_values().collect();
        let mut total_relics_owned = 0u64;
        let mut relics_ev = 0.0f64;
        let mut relics_by_tier = [0u64; 6];
        for g in &mut relics {
            for i in 0..4 {
                g.ev[i] = g
                    .drops
                    .iter()
                    .map(|d| {
                        let value = d.price.and_then(|p| p.value()).unwrap_or(0.0);
                        d.chance[i] / 100.0 * value * d.count as f64
                    })
                    .sum();
            }
            let owned_g = g.total_owned();
            total_relics_owned += owned_g;
            for i in 0..4 {
                relics_ev += g.ev[i] * g.owned[i] as f64;
            }
            for (i, t) in Tier::ALL.iter().enumerate() {
                if t.takes(&g.era) {
                    relics_by_tier[i] += owned_g;
                }
            }
        }

        let sets = prime_sets(cat, prices, &owned);
        let mut complete_sets = 0u64;
        let mut incomplete_sets = 0u64;
        let mut complete_set_value = 0.0f64;
        for s in &sets {
            complete_sets += s.complete;
            if s.complete == 0 {
                incomplete_sets += 1;
            } else if let Some(v) = s.price.and_then(|p| p.value()) {
                complete_set_value += v * s.complete as f64;
            }
        }

        let owned_by_path: AHashMap<String, u64> = owned
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();

        let stats = ModelStats {
            tradable_entries,
            tradable_total_value,
            category_values,
            prime_parts_ducats,
            total_relics_owned,
            relics_ev,
            relics_by_tier,
            complete_sets,
            incomplete_sets,
            complete_set_value,
        };

        Self {
            items,
            relics,
            sets,
            drops_from: cat.drops_from_map(),
            owned_by_path,
            stats,
        }
    }
}

fn drops<'a>(
    cat: &'a Catalog,
    prices: Option<&PriceBook>,
    manifest: &str,
    owned: &AHashMap<&str, u64>,
    cache: &mut AHashMap<&'a str, (String, Option<Price>, u64)>,
) -> Vec<Drop> {
    let rewards = cat.rewards(manifest);
    let mut tier_counts = [0u32; 3];
    for d in rewards {
        tier_counts[d.rarity as usize] += 1;
    }
    let mut out: Vec<Drop> = Vec::with_capacity(rewards.len());
    for d in rewards {
        let denom = tier_counts[d.rarity as usize].max(1) as f64;
        let mut chance = [0.0; 4];
        for (i, q) in Refinement::ALL.iter().enumerate() {
            chance[i] = q.tier_chance(d.rarity) / denom;
        }
        let (name, price, own) = cache.entry(d.path.as_str()).or_insert_with(|| {
            (
                cat.name(&d.path).into_owned(),
                prices.and_then(|p| p.price(&d.path, None, None)),
                owned.get(d.path.as_str()).copied().unwrap_or(0),
            )
        });
        out.push(Drop {
            name: name.clone(),
            rarity: d.rarity,
            count: d.count,
            chance,
            price: *price,
            owned: *own,
            path: d.path.clone(),
        });
    }
    out.sort_unstable_by(|a, b| b.rarity.cmp(&a.rarity).then_with(|| a.name.cmp(&b.name)));
    out
}

fn prime_sets(
    cat: &Catalog,
    prices: Option<&PriceBook>,
    owned: &AHashMap<&str, u64>,
) -> Vec<PrimeSet> {
    let count = |p: &str| owned.get(p).copied().unwrap_or(0);
    let mut out = Vec::with_capacity(cat.sets().len());
    for def in cat.sets() {
        // Fast reject unowned sets before allocating parts or looking up names/prices.
        let bp_owned = count(&def.blueprint);
        let has_any = bp_owned > 0 || def.parts.iter().any(|d| count(&d.path) > 0);
        if !has_any {
            continue;
        }
        let mut parts = Vec::with_capacity(def.parts.len() + 1);
        parts.push(SetPart {
            name: cat.name(&def.blueprint).into_owned(),
            path: def.blueprint.clone(),
            needed: 1,
            owned: bp_owned,
            built: 0,
            price: prices.and_then(|p| p.price(&def.blueprint, None, None)),
            slug: prices.and_then(|p| p.item(&def.blueprint)).map(|m| m.slug.clone()),
        });
        for d in &def.parts {
            let built = d.built.as_deref().map(count).unwrap_or(0);
            parts.push(SetPart {
                name: cat.name(&d.path).into_owned(),
                path: d.path.clone(),
                needed: d.needed,
                owned: count(&d.path),
                built,
                price: prices.and_then(|p| p.price(&d.path, None, None)),
                slug: prices.and_then(|p| p.item(&d.path)).map(|m| m.slug.clone()),
            });
        }
        let complete = parts
            .iter()
            .map(|p| p.owned / p.needed.max(1))
            .min()
            .unwrap_or(0);
        let mitem = prices.and_then(|p| p.item(&def.result));
        let info = cat.info(&def.result);
        let set_name = info
            .map(|i| i.name.as_str())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| pretty_path(&def.result));
        out.push(PrimeSet {
            name: set_name,
            icon: info.and_then(|i| i.icon.clone()),
            kind: def.kind,
            parts,
            complete,
            price: mitem.and_then(|m| prices?.price_for(m, None, None)),
            slug: mitem.map(|m| m.slug.clone()),
            vaulted: mitem.is_some_and(|m| m.vaulted),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the prime sets of the saved inventory: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a saved inventory and item data"]
    fn saved_inventory_sets() {
        let cat = Catalog::load(false).unwrap();
        let prices = PriceBook::load(false).ok();
        let raw = crate::api::load_saved_bytes().unwrap();
        let inv = crate::inventory::parse_bytes(&raw, &cat).unwrap();
        let model = Model::new(&inv, &cat, prices.as_ref());
        let complete = model.sets.iter().filter(|s| s.complete > 0).count();
        println!("sets {}, complete {complete}", model.sets.len());
        for s in model
            .sets
            .iter()
            .filter(|s| s.name.starts_with("Ak") || s.name.starts_with("Helios") || s.name.starts_with("Ash"))
            .take(8)
        {
            println!(
                "{} [{}] complete {} price {:?}",
                s.name,
                s.kind,
                s.complete,
                s.price.and_then(|p| p.value())
            );
            for p in &s.parts {
                println!(
                    "    {} {}/{} built {} {:?}",
                    p.name,
                    p.owned,
                    p.needed,
                    p.built,
                    p.price.and_then(|x| x.value())
                );
            }
        }
    }
}
