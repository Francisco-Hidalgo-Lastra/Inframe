//! Turns the raw inventory.php JSON into a flat list of rows.

use std::borrow::Cow;
use std::fmt;

use ahash::AHashMap;
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};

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

fn category_for(key: &str) -> &'static str {
    match key {
        "Suits" => "Warframes",
        "LongGuns" => "Primary",
        "Pistols" => "Secondary",
        "Melee" => "Melee",
        "SpaceSuits" => "Archwings",
        "SpaceGuns" => "Arch-guns",
        "SpaceMelee" => "Arch-melee",
        "Sentinels" | "KubrowPets" | "MoaPets" => "Companions",
        "SentinelWeapons" => "Companion weapons",
        "OperatorAmps" => "Amps",
        "Hoverboards" | "Motorcycles" => "K-Drives",
        "MechSuits" => "Necramechs",
        "CrewShips"
        | "CrewShipWeapons"
        | "CrewShipSalvagedWeapons"
        | "CrewShipRawSalvage"
        | "CrewShipHarnesses"
        | "CrewMembers" => "Railjack",
        "MiscItems" => "Resources and parts",
        "Recipes" => "Blueprints",
        "RawUpgrades" | "Upgrades" => "Mods",
        "Consumables" => "Consumables",
        "FusionTreasures" => "Ayatan",
        "LevelKeys" | "QuestKeys" | "KuvaKeys" => "Keys",
        "FlavourItems" => "Cosmetics",
        "ShipDecorations" => "Decorations",
        "Boosters" => "Boosters",
        "SpecialItems" => "Special",
        "DataKnives" => "Parazon",
        "Scoops" | "Drones" => "Gear",
        "DrifterMelee" | "OperatorSuits" | "Horses" | "Antiques" => "Drifter",
        _ => "Other",
    }
}

/// Arrays that hold settings or history rather than items.
fn should_skip(key: &str) -> bool {
    matches!(
        key,
        "Ships"
            | "PendingRecipes"
            | "XPInfo"
            | "Missions"
            | "ChallengeProgress"
            | "EquippedEmotes"
            | "WeaponSkins"
            | "Affiliations"
            | "PersonalTechProjects"
            | "LoreFragmentScans"
            | "SpectreLoadouts"
            | "EmailItems"
            | "FocusUpgrades"
            | "EvolutionProgress"
            | "KubrowPetPrints"
            | "CrewShipAmmo"
            | "CrewShipWeaponSkins"
            | "CrewShipSalvagedWeaponSkins"
    )
}

#[derive(Deserialize)]
struct Fingerprint<'a> {
    #[serde(default)]
    lvl: Option<u64>,
    #[serde(default, borrow)]
    compat: Option<Cow<'a, str>>,
}

/// Tolerant unsigned integer that ignores non-u64 JSON values (null, string, etc.).
struct TolerantU64(Option<u64>);

impl<'de> Deserialize<'de> for TolerantU64 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TolerantU64;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(Some(v)))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(u64::try_from(v).ok()))
            }
            fn visit_f64<E>(self, _v: f64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(None))
            }
            fn visit_bool<E>(self, _v: bool) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(None))
            }
            fn visit_str<E>(self, _v: &str) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(None))
            }
            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(None))
            }
            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(TolerantU64(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(TolerantU64(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(TolerantU64(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// Tolerant string that returns `None` for non-string JSON values.
struct TolerantStr<'a>(Option<Cow<'a, str>>);

impl<'de: 'a, 'a> Deserialize<'de> for TolerantStr<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TolerantStr<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(Some(Cow::Borrowed(v))))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(Some(Cow::Owned(v.to_owned()))))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(Some(Cow::Owned(v))))
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(TolerantStr(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(TolerantStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(TolerantStr(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

type MergeKey<'a> = (Cow<'a, str>, Option<u64>, &'static str, Cow<'a, str>, bool);

struct ItemElemSeed<'m, 'de> {
    merged: &'m mut AHashMap<MergeKey<'de>, u64>,
    category: &'static str,
    is_raw_upgrades: bool,
}

impl<'de> DeserializeSeed<'de> for &mut ItemElemSeed<'_, 'de> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        struct ElemVisitor<'a, 'm, 'de>(&'a mut ItemElemSeed<'m, 'de>);
        impl<'de> Visitor<'de> for ElemVisitor<'_, '_, 'de> {
            type Value = ();
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an inventory array element")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut item_type: Option<Cow<'de, str>> = None;
                let mut count: u64 = 1;
                let mut fp_str: Option<Cow<'de, str>> = None;
                let mut xp: u64 = 0;

                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    match k.as_ref() {
                        "ItemType" => item_type = map.next_value::<TolerantStr<'de>>()?.0,
                        "ItemCount" => {
                            if let Some(c) = map.next_value::<TolerantU64>()?.0 {
                                count = c;
                            }
                        }
                        "UpgradeFingerprint" => fp_str = map.next_value::<TolerantStr<'de>>()?.0,
                        "XP" => {
                            if let Some(x) = map.next_value::<TolerantU64>()?.0 {
                                xp = x;
                            }
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }

                let Some(path) = item_type else { return Ok(()) };
                if count == 0 {
                    return Ok(());
                }
                let mut rank = None;
                let mut compat: Cow<'de, str> = Cow::Borrowed("");
                if let Some(fp_s) = &fp_str
                    && (fp_s.contains("\"lvl\"") || fp_s.contains("\"compat\""))
                    && let Ok(fp) = serde_json::from_str::<Fingerprint<'_>>(fp_s)
                {
                    rank = fp.lvl;
                    if let Some(c) = fp.compat {
                        compat = Cow::Owned(c.into_owned());
                    }
                }
                if rank.is_none() && self.0.is_raw_upgrades {
                    rank = Some(0);
                }
                let leveled = xp > 0;
                let key = (path, rank, self.0.category, compat, leveled);
                *self.0.merged.entry(key).or_default() += count;
                Ok(())
            }
            // Non-object elements in unknown arrays are ignored cleanly.
            fn visit_bool<E>(self, _: bool) -> std::result::Result<(), E> { Ok(()) }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_str<E>(self, _: &str) -> std::result::Result<(), E> { Ok(()) }
            fn visit_unit<E>(self) -> std::result::Result<(), E> { Ok(()) }
            fn visit_none<E>(self) -> std::result::Result<(), E> { Ok(()) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(())
            }
        }
        deserializer.deserialize_any(ElemVisitor(self))
    }
}

struct ArrayOrIgnoreSeed<'m, 'de> {
    merged: &'m mut AHashMap<MergeKey<'de>, u64>,
    category: &'static str,
    is_raw_upgrades: bool,
}

impl<'de> DeserializeSeed<'de> for ArrayOrIgnoreSeed<'_, 'de> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        struct V<'m, 'de>(ArrayOrIgnoreSeed<'m, 'de>);
        impl<'de> Visitor<'de> for V<'_, 'de> {
            type Value = ();
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("inventory value")
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut elem_seed = ItemElemSeed {
                    merged: self.0.merged,
                    category: self.0.category,
                    is_raw_upgrades: self.0.is_raw_upgrades,
                };
                while seq.next_element_seed(&mut elem_seed)?.is_some() {}
                Ok(())
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<(), E> { Ok(()) }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<(), E> { Ok(()) }
            fn visit_str<E>(self, _: &str) -> std::result::Result<(), E> { Ok(()) }
            fn visit_unit<E>(self) -> std::result::Result<(), E> { Ok(()) }
            fn visit_none<E>(self) -> std::result::Result<(), E> { Ok(()) }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(())
            }
        }
        deserializer.deserialize_any(V(self))
    }
}

/// Streaming single-pass parser directly from raw `inventory.php` JSON bytes.
/// Skips unused top-level arrays and all unused per-item config fields without
/// allocating a `serde_json::Value` tree.
pub fn parse_bytes(bytes: &[u8], catalog: &Catalog) -> Result<Inventory> {
    struct RootVisitor;
    impl<'de> Visitor<'de> for RootVisitor {
        type Value = (Summary, AHashMap<MergeKey<'de>, u64>);
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("inventory JSON object")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut summary = Summary::default();
            let mut merged: AHashMap<MergeKey<'de>, u64> = AHashMap::with_capacity(5_000);
            while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                match key.as_ref() {
                    "PremiumCredits" => summary.platinum = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    "RegularCredits" => summary.credits = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    "FusionPoints" => summary.endo = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    "PrimeTokens" => summary.aya = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    "TradesRemaining" => summary.trades_left = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    "PlayerLevel" => summary.mastery_rank = map.next_value::<TolerantU64>()?.0.unwrap_or(0),
                    k if should_skip(k) => {
                        map.next_value::<IgnoredAny>()?;
                    }
                    k => {
                        let category = category_for(k);
                        let is_raw_upgrades = k == "RawUpgrades";
                        map.next_value_seed(ArrayOrIgnoreSeed {
                            merged: &mut merged,
                            category,
                            is_raw_upgrades,
                        })?;
                    }
                }
            }
            Ok((summary, merged))
        }
    }

    let mut de = serde_json::Deserializer::from_slice(bytes);
    let (summary, merged) = de
        .deserialize_map(RootVisitor)
        .context("inventory is not valid JSON")?;

    let mut rows = Vec::with_capacity(merged.len());
    for ((path, rank, category, compat, leveled), count) in merged {
        let info = catalog.info(&path);
        let base_name: Cow<'_, str> = info
            .map(|i| i.name.as_str())
            .filter(|n| !n.is_empty())
            .map(Cow::Borrowed)
            .unwrap_or_else(|| Cow::Owned(crate::catalog::pretty_path(&path)));
        let name = if !compat.is_empty() {
            format!("{} ({})", base_name, catalog.name(&compat))
        } else {
            base_name.into_owned()
        };
        let (info_tradable, info_kind, max_rank) = match info {
            Some(i) => (i.tradable, i.kind, i.max_rank),
            None => (false, None, None),
        };
        // Riven mods are tradable but live under a separate path tree.
        let tradable = (info_tradable || path.contains("/Randomized/")) && !leveled;
        rows.push(Row {
            name,
            category: info_kind.unwrap_or(category),
            count,
            rank,
            max_rank,
            tradable,
            path: path.into_owned(),
        });
    }

    Ok(Inventory { rows, summary })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks name coverage against the saved inventory: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a saved inventory and item data"]
    fn saved_inventory_names() {
        let cat = Catalog::load(false).unwrap();
        let raw = crate::api::load_saved_bytes().unwrap();
        let inv = parse_bytes(&raw, &cat).unwrap();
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
