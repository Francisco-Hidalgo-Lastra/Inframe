//! Item names and tradability from the community-maintained public export
//! (github.com/calamity-inc/warframe-public-export-plus), cached on disk.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::{Map, Value};

const BASE_URL: &str =
    "https://github.com/calamity-inc/warframe-public-export-plus/raw/refs/heads/senpai/";

const EXPORTS: &[&str] = &[
    "ExportWarframes",
    "ExportWeapons",
    "ExportSentinels",
    "ExportResources",
    "ExportUpgrades",
    "ExportArcanes",
    "ExportRecipes",
    "ExportRelics",
    "ExportCustoms",
    "ExportGear",
    "ExportKeys",
    "ExportFlavour",
    "ExportDrones",
    "ExportBoosters",
    "ExportRailjackWeapons",
    "ExportAnimals",
    "ExportAvionics",
];

const DICT: &str = "dict.en";

#[derive(Clone, Debug, Default)]
pub struct ItemInfo {
    pub name: String,
    pub tradable: bool,
    /// Category that overrides the inventory array the item came from.
    pub kind: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refinement {
    Intact,
    Exceptional,
    Flawless,
    Radiant,
}

impl Refinement {
    pub const ALL: [Refinement; 4] = [
        Refinement::Intact,
        Refinement::Exceptional,
        Refinement::Flawless,
        Refinement::Radiant,
    ];

    fn from_quality(q: &str) -> Option<Self> {
        Some(match q {
            "VPQ_BRONZE" => Self::Intact,
            "VPQ_SILVER" => Self::Exceptional,
            "VPQ_GOLD" => Self::Flawless,
            "VPQ_PLATINUM" => Self::Radiant,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Intact => "Intact",
            Self::Exceptional => "Exceptional",
            Self::Flawless => "Flawless",
            Self::Radiant => "Radiant",
        }
    }

    /// warframe.market's subtype name.
    pub fn subtype(self) -> &'static str {
        match self {
            Self::Intact => "intact",
            Self::Exceptional => "exceptional",
            Self::Flawless => "flawless",
            Self::Radiant => "radiant",
        }
    }

    /// Chance, in percent, that a run gives a reward of this rarity.
    /// Split evenly between the rewards of that rarity.
    pub fn tier_chance(self, rarity: Rarity) -> f64 {
        let [common, uncommon, rare] = match self {
            Self::Intact => [76.0, 22.0, 2.0],
            Self::Exceptional => [70.0, 26.0, 4.0],
            Self::Flawless => [60.0, 34.0, 6.0],
            Self::Radiant => [50.0, 40.0, 10.0],
        };
        match rarity {
            Rarity::Common => common,
            Rarity::Uncommon => uncommon,
            Rarity::Rare => rare,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
}

impl Rarity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Common => "Common",
            Self::Uncommon => "Uncommon",
            Self::Rare => "Rare",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RelicInfo {
    /// Path without the refinement suffix; warframe.market uses this one.
    pub base: String,
    /// "Lith C4"
    pub title: String,
    pub era: String,
    pub refinement: Refinement,
    pub manifest: String,
    pub vaulted: bool,
}

#[derive(Clone, Debug)]
pub struct Reward {
    pub path: String,
    pub rarity: Rarity,
    pub count: u64,
}

#[derive(Default)]
pub struct Catalog {
    items: HashMap<String, ItemInfo>,
    relics: HashMap<String, RelicInfo>,
    rewards: HashMap<String, Vec<Reward>>,
    ducats: HashMap<String, u64>,
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("export")
}

fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut resp = ureq::get(url).call().with_context(|| format!("GET {url}"))?;
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(200 << 20)
        .read_to_vec()?;
    Ok(bytes)
}

/// Loads one export file from the cache, downloading it when missing or when `refresh` is set.
fn load_file(name: &str, refresh: bool) -> Result<Map<String, Value>> {
    let path = cache_dir().join(format!("{name}.json"));
    if refresh || !path.exists() {
        let bytes = fetch(&format!("{BASE_URL}{name}.json"))?;
        std::fs::create_dir_all(cache_dir())?;
        std::fs::write(&path, &bytes)?;
    }
    let text = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    match serde_json::from_slice(&text)? {
        Value::Object(map) => Ok(map),
        _ => anyhow::bail!("{name}.json is not an object"),
    }
}


impl Catalog {
    pub fn load(refresh: bool) -> Result<Self> {
        let dict = load_file(DICT, refresh)?;
        let tr = |key: &str| -> Option<String> {
            dict.get(key).and_then(Value::as_str).map(strip_tags)
        };

        let mut items: HashMap<String, ItemInfo> = HashMap::new();
        let mut relics = HashMap::new();
        let mut ducats = HashMap::new();
        let mut recipes = Map::new();

        for &export in EXPORTS {
            let data = match load_file(export, refresh) {
                Ok(d) => d,
                // A missing optional export only costs names, so keep going.
                Err(e) if export != "ExportResources" => {
                    eprintln!("skipping {export}: {e:#}");
                    continue;
                }
                Err(e) => return Err(e),
            };
            if export == "ExportRecipes" {
                recipes = data;
                continue;
            }
            for (path, v) in &data {
                if let Some(d) = v["primeSellingPrice"].as_u64() {
                    ducats.insert(path.clone(), d);
                }
                let relic = (export == "ExportRelics")
                    .then(|| relic_info(path, v))
                    .flatten();
                let name = if let Some(r) = &relic {
                    let name = format!("{} Relic ({})", r.title, r.refinement.label());
                    relics.insert(path.clone(), r.clone());
                    name
                } else {
                    v["name"].as_str().and_then(&tr).unwrap_or_default()
                };
                let is_prime_part = export == "ExportResources"
                    && v.get("primeSellingPrice").is_some();
                let kind = match export {
                    "ExportRelics" => Some("Relics"),
                    "ExportArcanes" => Some("Arcanes"),
                    _ if is_prime_part => Some("Prime parts"),
                    _ => None,
                };
                let tradable = match export {
                    "ExportRelics" | "ExportArcanes" => true,
                    // Prime parts carry a ducat value; Ayatan sculptures are fusion treasures.
                    "ExportResources" => {
                        v.get("primeSellingPrice").is_some()
                            || v["parentName"]
                                .as_str()
                                .is_some_and(|p| p.contains("FusionTreasure"))
                    }
                    _ => v["tradable"].as_bool().unwrap_or(false),
                };
                // Boosters are listed under their store item; the inventory uses typeName.
                let key = match (export, v["typeName"].as_str()) {
                    ("ExportBoosters", Some(t)) => t.to_owned(),
                    _ => path.clone(),
                };
                items.insert(key, ItemInfo { name, tradable, kind });
            }
        }

        let bp_fmt = tr("/Lotus/Language/Items/BlueprintAndItem")
            .unwrap_or_else(|| "|ITEM| Blueprint".into());
        for (path, v) in &recipes {
            let result = v["resultType"].as_str().unwrap_or("");
            let result_name = items
                .get(result)
                .map(|i| i.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| pretty_path(result));
            let tradable = v["tradable"].as_bool().unwrap_or(false);
            if let Some(d) = v["primeSellingPrice"].as_u64() {
                ducats.insert(path.clone(), d);
            }
            items.insert(
                path.clone(),
                ItemInfo {
                    name: bp_fmt.replace("|ITEM|", &result_name),
                    tradable,
                    kind: None,
                },
            );
        }

        let rewards = load_rewards(&relics, refresh)?;

        Ok(Self {
            items,
            relics,
            rewards,
            ducats,
        })
    }

    pub fn relic(&self, path: &str) -> Option<&RelicInfo> {
        self.relics.get(path)
    }

    pub fn all_relics(&self) -> impl Iterator<Item = &RelicInfo> {
        self.relics.values()
    }

    pub fn rewards(&self, manifest: &str) -> &[Reward] {
        self.rewards.get(manifest).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn ducats(&self, path: &str) -> Option<u64> {
        self.ducats.get(path).copied()
    }

    pub fn get(&self, path: &str) -> ItemInfo {
        match self.items.get(path) {
            Some(i) if !i.name.is_empty() => i.clone(),
            Some(i) => ItemInfo {
                name: pretty_path(path),
                ..i.clone()
            },
            None => ItemInfo {
                name: pretty_path(path),
                ..Default::default()
            },
        }
    }

    #[cfg(test)]
    pub fn contains(&self, path: &str) -> bool {
        self.items.contains_key(path)
    }

}

fn relic_info(path: &str, v: &Value) -> Option<RelicInfo> {
    let refinement = Refinement::from_quality(v["quality"].as_str()?)?;
    let suffix = match refinement {
        Refinement::Intact => "Bronze",
        Refinement::Exceptional => "Silver",
        Refinement::Flawless => "Gold",
        Refinement::Radiant => "Platinum",
    };
    let era = v["era"].as_str().unwrap_or("").to_owned();
    let category = v["category"].as_str().unwrap_or("");
    Some(RelicInfo {
        base: path.strip_suffix(suffix).unwrap_or(path).to_owned(),
        title: format!("{era} {category}"),
        era,
        refinement,
        manifest: v["rewardManifest"].as_str()?.to_owned(),
        vaulted: v.get("vaultedAt").is_some(),
    })
}

/// Reward tables of the relics only; the export holds many other mission decks.
fn load_rewards(
    relics: &HashMap<String, RelicInfo>,
    refresh: bool,
) -> Result<HashMap<String, Vec<Reward>>> {
    let data = load_file("ExportRewards", refresh)?;
    let mut out = HashMap::new();
    for r in relics.values() {
        if out.contains_key(&r.manifest) {
            continue;
        }
        let Some(tiers) = data.get(&r.manifest).and_then(Value::as_array) else {
            continue;
        };
        let list = tiers
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|e| {
                let rarity = match e["rarity"].as_str()? {
                    "COMMON" => Rarity::Common,
                    "UNCOMMON" => Rarity::Uncommon,
                    "RARE" | "LEGENDARY" => Rarity::Rare,
                    _ => return None,
                };
                // Rewards are listed as store items; the inventory uses the item itself.
                let path = e["type"].as_str()?.replacen("/Lotus/StoreItems/", "/Lotus/", 1);
                Some(Reward {
                    path,
                    rarity,
                    count: e["itemCount"].as_u64().unwrap_or(1),
                })
            })
            .collect();
        out.insert(r.manifest.clone(), list);
    }
    Ok(out)
}

/// Drops markup tags such as "<ARCHWING> " that the game turns into icons.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else { break };
        out.push_str(&rest[..open]);
        rest = rest[open + close + 1..].trim_start();
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// Fallback name for paths the export does not know: the last path segment,
/// split at case changes ("SmeetaPetWeapon" becomes "Smeeta Pet Weapon").
pub fn pretty_path(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or(path);
    let mut out = String::with_capacity(last.len() + 8);
    let mut prev_lower = false;
    for c in last.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        out.push(c);
    }
    out
}
