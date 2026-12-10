//! Turns the raw inventory.php JSON into a flat list of rows.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::catalog::Catalog;

#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub category: &'static str,
    pub count: u64,
    /// Mod or arcane rank, when the inventory stores one.
    pub rank: Option<u64>,
    /// Highest rank an arcane can reach.
    pub max_rank: Option<u64>,
    pub tradable: bool,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub platinum: u64,
    pub credits: u64,
    pub endo: u64,
    pub aya: u64,
    pub trades_left: u64,
    pub mastery_rank: u64,
}

pub struct Inventory {
    pub rows: Vec<Row>,
    pub summary: Summary,
}

/// Top-level inventory arrays, with the label shown in the app.
/// Arrays not listed here still show up, under "Other".
const CATEGORIES: &[(&str, &str)] = &[
    ("Suits", "Warframes"),
    ("LongGuns", "Primary"),
    ("Pistols", "Secondary"),
    ("Melee", "Melee"),
    ("SpaceSuits", "Archwings"),
    ("SpaceGuns", "Arch-guns"),
    ("SpaceMelee", "Arch-melee"),
    ("Sentinels", "Companions"),
    ("SentinelWeapons", "Companion weapons"),
    ("KubrowPets", "Companions"),
    ("MoaPets", "Companions"),
    ("OperatorAmps", "Amps"),
    ("Hoverboards", "K-Drives"),
    ("MechSuits", "Necramechs"),
    ("CrewShips", "Railjack"),
    ("CrewShipWeapons", "Railjack"),
    ("CrewShipSalvagedWeapons", "Railjack"),
    ("CrewShipRawSalvage", "Railjack"),
    ("MiscItems", "Resources and parts"),
    ("Recipes", "Blueprints"),
    ("RawUpgrades", "Mods"),
    ("Upgrades", "Mods"),
    ("Consumables", "Consumables"),
    ("FusionTreasures", "Ayatan"),
    ("LevelKeys", "Keys"),
    ("QuestKeys", "Keys"),
    ("FlavourItems", "Cosmetics"),
    ("ShipDecorations", "Decorations"),
    ("Boosters", "Boosters"),
    ("SpecialItems", "Special"),
    ("DataKnives", "Parazon"),
    ("Scoops", "Gear"),
    ("Drones", "Gear"),
    ("KuvaKeys", "Keys"),
    ("DrifterMelee", "Drifter"),
    ("OperatorSuits", "Drifter"),
    ("Horses", "Drifter"),
    ("Motorcycles", "K-Drives"),
    ("Antiques", "Drifter"),
    ("CrewShipHarnesses", "Railjack"),
    ("CrewMembers", "Railjack"),
];

fn category_for(key: &str) -> Option<&'static str> {
    CATEGORIES.iter().find(|(k, _)| *k == key).map(|(_, l)| *l)
}

/// Arrays that hold settings or history rather than items.
const SKIP: &[&str] = &[
    "Ships",
    "PendingRecipes",
    "XPInfo",
    "Missions",
    "ChallengeProgress",
    "EquippedEmotes",
    "WeaponSkins",
    "Affiliations",
    "PersonalTechProjects",
    "LoreFragmentScans",
    "SpectreLoadouts",
    "EmailItems",
    "FocusUpgrades",
    "EvolutionProgress",
    "KubrowPetPrints",
    "CrewShipAmmo",
    "CrewShipWeaponSkins",
    "CrewShipSalvagedWeaponSkins",
];

/// Ranked mods store `{"lvl":N}` as a JSON string in UpgradeFingerprint.
/// Riven mods store their weapon there too, as `"compat"`.
fn fingerprint(item: &Value) -> Option<Value> {
    let fp = item.get("UpgradeFingerprint")?.as_str()?;
    serde_json::from_str(fp).ok()
}

fn u(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

pub fn parse(json: &Value, catalog: &Catalog) -> Inventory {
    let summary = Summary {
        platinum: u(json, "PremiumCredits"),
        credits: u(json, "RegularCredits"),
        endo: u(json, "FusionPoints"),
        aya: u(json, "PrimeTokens"),
        trades_left: u(json, "TradesRemaining"),
        mastery_rank: u(json, "PlayerLevel"),
    };

    // Merge identical (item, rank) stacks so ranked mods with the same rank show once.
    // The key's String is the riven's weapon path, empty for everything else.
    // The bool marks gear that has gained affinity, which can no longer be traded.
    type Key = (String, Option<u64>, &'static str, String, bool);
    let mut merged: BTreeMap<Key, u64> = BTreeMap::new();

    if let Some(obj) = json.as_object() {
        for (key, value) in obj {
            if SKIP.contains(&key.as_str()) {
                continue;
            }
            let Some(arr) = value.as_array() else { continue };
            let category = category_for(key).unwrap_or("Other");
            for item in arr {
                let Some(path) = item.get("ItemType").and_then(Value::as_str) else {
                    continue;
                };
                let count = item.get("ItemCount").and_then(Value::as_u64).unwrap_or(1);
                if count == 0 {
                    continue;
                }
                let fp = fingerprint(item);
                let rank = match fp.as_ref().and_then(|f| f.get("lvl")).and_then(Value::as_u64) {
                    // RawUpgrades hold stacks of unranked mods and arcanes.
                    None if key == "RawUpgrades" => Some(0),
                    r => r,
                };
                let compat = fp
                    .as_ref()
                    .and_then(|f| f.get("compat"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let leveled = item.get("XP").and_then(Value::as_u64).unwrap_or(0) > 0;
                *merged
                    .entry((path.to_owned(), rank, category, compat, leveled))
                    .or_default() += count;
            }
        }
    }

    let rows = merged
        .into_iter()
        .map(|((path, rank, category, compat, leveled), count)| {
            let mut info = catalog.get(&path);
            if !compat.is_empty() {
                info.name = format!("{} ({})", info.name, catalog.get(&compat).name);
            }
            // Riven mods are tradable but live under a separate path tree.
            let tradable = (info.tradable || path.contains("/Randomized/")) && !leveled;
            Row {
                name: info.name,
                category: info.kind.unwrap_or(category),
                count,
                rank,
                max_rank: info.max_rank,
                tradable,
                path,
            }
        })
        .collect();

    Inventory { rows, summary }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks name coverage against the saved inventory: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a saved inventory and item data"]
    fn saved_inventory_names() {
        let cat = Catalog::load(false).unwrap();
        let raw = crate::api::load_saved().unwrap();
        let inv = parse(&raw, &cat);
        let unnamed: Vec<_> = inv.rows.iter().filter(|r| !cat.contains(&r.path)).collect();
        println!("rows {}, unnamed {}", inv.rows.len(), unnamed.len());
        for r in unnamed.iter().take(40) {
            println!("  {:<22} {}", r.category, r.path);
        }
        let tradable: Vec<_> = inv.rows.iter().filter(|r| r.tradable).collect();
        println!("tradable {}", tradable.len());
        for r in tradable.iter().step_by(tradable.len().max(1) / 30 + 1) {
            println!("  {:<22} {} x{} rank {:?}", r.category, r.name, r.count, r.rank);
        }
    }
}
