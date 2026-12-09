//! Data the tabs show, derived from the inventory, the item catalog and prices.

use std::collections::{BTreeMap, HashMap};

use crate::catalog::{Catalog, Rarity, Refinement};
use crate::inventory::{Inventory, Row};
use crate::market::{Price, PriceBook};

/// What warframe.market needs to identify one inventory row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MarketKey {
    pub slug: String,
    pub rank: Option<u64>,
    pub subtype: Option<&'static str>,
}

#[derive(Clone)]
pub struct Item {
    pub row: Row,
    pub price: Option<Price>,
    pub ducats: Option<u64>,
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
    pub ducats: Option<u64>,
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
    pub drops: Vec<Drop>,
    pub slug: Option<String>,
    /// Market price of the relic itself, per refinement.
    pub price: [Option<Price>; 4],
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
}

pub struct SetPart {
    /// Tradable path, also the one relics drop.
    pub path: String,
    pub name: String,
    pub needed: u64,
    /// Copies owned, unbuilt and built together.
    pub owned: u64,
    /// Of `owned`, the copies already built into a component.
    pub built: u64,
    pub price: Option<Price>,
    pub ducats: Option<u64>,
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
    /// Copies of the finished item.
    pub finished: u64,
    pub price: Option<Price>,
    pub slug: Option<String>,
    pub vaulted: bool,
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

    /// Sum of the part prices for one set, when all are priced.
    pub fn parts_value(&self) -> Option<f64> {
        self.parts
            .iter()
            .map(|p| p.price.and_then(|x| x.value()).map(|v| v * p.needed as f64))
            .sum()
    }
}

pub struct Model {
    pub items: Vec<Item>,
    pub relics: Vec<RelicGroup>,
    /// Prime sets with at least one part owned.
    pub sets: Vec<PrimeSet>,
    /// For each relic reward, the relics that drop it.
    pub drops_from: HashMap<String, Vec<(String, Rarity)>>,
}

impl Model {
    pub fn new(inv: &Inventory, cat: &Catalog, prices: Option<&PriceBook>) -> Self {
        let mut owned: HashMap<&str, u64> = HashMap::new();
        for r in &inv.rows {
            *owned.entry(r.path.as_str()).or_default() += r.count;
        }

        let items = inv
            .rows
            .iter()
            .map(|row| {
                let relic = cat.relic(&row.path);
                let (path, rank, subtype) = match relic {
                    Some(r) => (r.base.as_str(), None, Some(r.refinement.subtype())),
                    None => (row.path.as_str(), row.rank, None),
                };
                let mitem = prices.and_then(|p| p.item(path));
                Item {
                    price: prices.and_then(|p| p.price(path, rank, subtype)),
                    ducats: cat
                        .ducats(&row.path)
                        .or_else(|| mitem.and_then(|m| m.ducats)),
                    market: mitem.map(|m| MarketKey {
                        slug: m.slug.clone(),
                        rank: m.max_rank.map(|max| rank.unwrap_or(0).min(max)),
                        subtype,
                    }),
                    row: row.clone(),
                }
            })
            .collect();

        // Group owned relics by their base path, across refinements.
        let mut groups: BTreeMap<String, RelicGroup> = BTreeMap::new();
        for r in &inv.rows {
            let Some(info) = cat.relic(&r.path) else { continue };
            let g = groups.entry(info.base.clone()).or_insert_with(|| {
                let mitem = prices.and_then(|p| p.item(&info.base));
                RelicGroup {
                    title: info.title.clone(),
                    era: info.era.clone(),
                    vaulted: mitem.map(|m| m.vaulted).unwrap_or(info.vaulted),
                    owned: [0; 4],
                    ev: [0.0; 4],
                    drops: drops(cat, prices, &info.manifest, &owned),
                    slug: mitem.map(|m| m.slug.clone()),
                    price: Refinement::ALL.map(|q| {
                        prices.and_then(|p| p.price(&info.base, None, Some(q.subtype())))
                    }),
                }
            });
            let idx = Refinement::ALL
                .iter()
                .position(|&q| q == info.refinement)
                .unwrap_or(0);
            g.owned[idx] += r.count;
        }
        let mut relics: Vec<RelicGroup> = groups.into_values().collect();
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
        }

        let mut drops_from: HashMap<String, Vec<(String, Rarity)>> = HashMap::new();
        for info in cat.all_relics() {
            if info.refinement != Refinement::Intact {
                continue;
            }
            for d in cat.rewards(&info.manifest) {
                drops_from
                    .entry(d.path.clone())
                    .or_default()
                    .push((info.title.clone(), d.rarity));
            }
        }
        for list in drops_from.values_mut() {
            list.sort();
            list.dedup();
        }

        let sets = prime_sets(cat, prices, &owned);

        Self {
            items,
            relics,
            sets,
            drops_from,
        }
    }
}

fn drops(
    cat: &Catalog,
    prices: Option<&PriceBook>,
    manifest: &str,
    owned: &HashMap<&str, u64>,
) -> Vec<Drop> {
    let rewards = cat.rewards(manifest);
    let in_tier = |r: Rarity| rewards.iter().filter(|d| d.rarity == r).count().max(1) as f64;
    let mut out: Vec<Drop> = rewards
        .iter()
        .map(|d| {
            let mut chance = [0.0; 4];
            for (i, q) in Refinement::ALL.iter().enumerate() {
                chance[i] = q.tier_chance(d.rarity) / in_tier(d.rarity);
            }
            Drop {
                name: cat.get(&d.path).name,
                rarity: d.rarity,
                count: d.count,
                chance,
                price: prices.and_then(|p| p.price(&d.path, None, None)),
                ducats: cat.ducats(&d.path),
                owned: owned.get(d.path.as_str()).copied().unwrap_or(0),
                path: d.path.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.rarity.cmp(&a.rarity).then_with(|| a.name.cmp(&b.name)));
    out
}

fn prime_sets(
    cat: &Catalog,
    prices: Option<&PriceBook>,
    owned: &HashMap<&str, u64>,
) -> Vec<PrimeSet> {
    let count = |p: &str| owned.get(p).copied().unwrap_or(0);
    let mut out = Vec::new();
    for def in cat.sets() {
        let mut parts = vec![SetPart {
            name: cat.get(&def.blueprint).name,
            path: def.blueprint.clone(),
            needed: 1,
            owned: count(&def.blueprint),
            built: 0,
            price: prices.and_then(|p| p.price(&def.blueprint, None, None)),
            ducats: cat.ducats(&def.blueprint),
        }];
        for d in &def.parts {
            let built = d.built.as_deref().map(count).unwrap_or(0);
            parts.push(SetPart {
                name: cat.get(&d.path).name,
                path: d.path.clone(),
                needed: d.needed,
                owned: count(&d.path) + built,
                built,
                price: prices.and_then(|p| p.price(&d.path, None, None)),
                ducats: cat.ducats(&d.path),
            });
        }
        if parts.iter().all(|p| p.owned == 0) {
            continue;
        }
        let complete = parts.iter().map(|p| p.owned / p.needed.max(1)).min().unwrap_or(0);
        let mitem = prices.and_then(|p| p.item(&def.result));
        out.push(PrimeSet {
            name: cat.get(&def.result).name,
            kind: def.kind,
            parts,
            complete,
            finished: count(&def.result),
            price: prices.and_then(|p| p.price(&def.result, None, None)),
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
        let raw = crate::api::load_saved().unwrap();
        let inv = crate::inventory::parse(&raw, &cat);
        let model = Model::new(&inv, &cat, prices.as_ref());
        let complete = model.sets.iter().filter(|s| s.complete > 0).count();
        println!("sets {}, complete {complete}", model.sets.len());
        for s in model.sets.iter().filter(|s| s.name.starts_with("Ak") || s.name.starts_with("Helios") || s.name.starts_with("Ash")).take(8) {
            println!("{} [{}] complete {} price {:?}", s.name, s.kind, s.complete, s.price.and_then(|p| p.value()));
            for p in &s.parts {
                println!("    {} {}/{} built {} {:?}", p.name, p.owned, p.needed, p.built, p.price.and_then(|x| x.value()));
            }
        }
    }
}
