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

#[derive(Default)]
pub struct Catalog {
    items: HashMap<String, ItemInfo>,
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

fn relic_quality(q: &str) -> &'static str {
    match q {
        "VPQ_BRONZE" => "Intact",
        "VPQ_SILVER" => "Exceptional",
        "VPQ_GOLD" => "Flawless",
        "VPQ_PLATINUM" => "Radiant",
        _ => "",
    }
}

impl Catalog {
    pub fn load(refresh: bool) -> Result<Self> {
        let dict = load_file(DICT, refresh)?;
        let tr = |key: &str| -> Option<String> {
            dict.get(key).and_then(Value::as_str).map(strip_tags)
        };

        let mut items: HashMap<String, ItemInfo> = HashMap::new();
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
                let name = if export == "ExportRelics" {
                    let era = v["era"].as_str().unwrap_or("");
                    let cat = v["category"].as_str().unwrap_or("");
                    let q = relic_quality(v["quality"].as_str().unwrap_or(""));
                    format!("{era} {cat} Relic ({q})")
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
            items.insert(
                path.clone(),
                ItemInfo {
                    name: bp_fmt.replace("|ITEM|", &result_name),
                    tradable,
                    kind: None,
                },
            );
        }

        Ok(Self { items })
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

    pub fn len(&self) -> usize {
        self.items.len()
    }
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
