//! Item names and tradability from the community-maintained public export
//! (github.com/calamity-inc/warframe-public-export-plus), cached on disk.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::bincache;
use crate::weapons::{self, RawWeapon, Weapon};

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

pub const DICT: &str = "dict.en";
const CACHE_MAGIC: &[u8; 4] = b"IFCT";
const CACHE_VERSION: u32 = 1;

static HTTP_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

pub fn http_agent() -> &'static ureq::Agent {
    HTTP_AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into()
    })
}

#[derive(Clone, Debug, Default)]
pub struct ItemInfo {
    pub name: String,
    pub tradable: bool,
    /// Category that overrides the inventory array the item came from.
    pub kind: Option<&'static str>,
    /// Highest rank of an arcane, from the length of its stat table.
    pub max_rank: Option<u64>,
    /// Game path of the item's picture, such as "/Lotus/Interface/Icons/....png".
    pub icon: Option<String>,
}

fn item_kind_to_u8(k: Option<&'static str>) -> u8 {
    match k {
        None => 0,
        Some("Relics") => 1,
        Some("Arcanes") => 2,
        Some("Prime parts") => 3,
        _ => 255,
    }
}

fn item_kind_from_u8(b: u8) -> Option<Option<&'static str>> {
    Some(match b {
        0 => None,
        1 => Some("Relics"),
        2 => Some("Arcanes"),
        3 => Some("Prime parts"),
        _ => return None,
    })
}

fn set_kind_to_u8(k: &'static str) -> u8 {
    match k {
        "Archwings" => 0,
        "Warframes" => 1,
        "Companions" => 2,
        "Primary" => 3,
        "Secondary" => 4,
        "Melee" => 5,
        "Arch-guns" => 6,
        "Arch-melee" => 7,
        "Companion weapons" => 8,
        "Other" => 9,
        _ => 255,
    }
}

fn set_kind_from_u8(b: u8) -> Option<&'static str> {
    Some(match b {
        0 => "Archwings",
        1 => "Warframes",
        2 => "Companions",
        3 => "Primary",
        4 => "Secondary",
        5 => "Melee",
        6 => "Arch-guns",
        7 => "Arch-melee",
        8 => "Companion weapons",
        9 => "Other",
        _ => return None,
    })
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

    pub fn index(self) -> usize {
        self as usize
    }

    fn from_u8(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Intact),
            1 => Some(Self::Exceptional),
            2 => Some(Self::Flawless),
            3 => Some(Self::Radiant),
            _ => None,
        }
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

    fn from_u8(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Common),
            1 => Some(Self::Uncommon),
            2 => Some(Self::Rare),
            _ => None,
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

/// One part of a prime set.
#[derive(Clone, Debug)]
pub struct SetPartDef {
    /// The path that trades and drops from relics: the blueprint for
    /// warframe components, the part itself for weapon parts.
    pub path: String,
    /// The built component, which also counts toward the set.
    pub built: Option<String>,
    pub needed: u64,
}

/// A prime item and the parts its main blueprint takes.
#[derive(Clone, Debug)]
pub struct SetDef {
    /// The finished item. warframe.market lists the set under this path.
    pub result: String,
    pub blueprint: String,
    pub parts: Vec<SetPartDef>,
    /// "Warframes", "Primary", ...
    pub kind: &'static str,
}

#[derive(Default)]
pub struct Catalog {
    items: AHashMap<String, ItemInfo>,
    relics: AHashMap<String, RelicInfo>,
    rewards: AHashMap<String, Vec<Reward>>,
    ducats: AHashMap<String, u64>,
    drops_from: Arc<AHashMap<String, Vec<(String, Rarity)>>>,
    sets: Vec<SetDef>,
    weapons: Vec<Weapon>,
    incarnon_weapons: usize,
    rank40_weapons: usize,
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("export")
}

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut resp = http_agent()
        .get(url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(200 << 20)
        .read_to_vec()?;
    Ok(bytes)
}

fn export_file_lock(name: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<AHashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(AHashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(name.to_owned())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Reads an export JSON file's raw bytes from disk, downloading it when missing
/// or when `refresh` is set. Serializes concurrent downloads of the same file
/// and writes atomically so sibling readers never see partial files.
pub fn read_export_bytes(name: &str, refresh: bool) -> Result<Vec<u8>> {
    let dir = cache_dir();
    let path = dir.join(format!("{name}.json"));
    if !refresh && let Ok(bytes) = std::fs::read(&path) {
        return Ok(bytes);
    }
    let lock = export_file_lock(name);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !refresh && let Ok(bytes) = std::fs::read(&path) {
        return Ok(bytes);
    }
    let bytes = fetch(&format!("{BASE_URL}{name}.json"))?;
    bincache::write_atomic(&path, &bytes);
    Ok(bytes)
}

/// Counts JSON array elements without allocating a `Vec`.
#[derive(Default)]
struct SeqLen(usize);

impl<'de> Deserialize<'de> for SeqLen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SeqLen;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence or null")
            }
            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(SeqLen(0))
            }
            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(SeqLen(0))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut n = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(SeqLen(n))
            }
        }
        deserializer.deserialize_any(V)
    }
}

// --- Minimal typed deserializers (skip 95%+ unused JSON fields without allocating) ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGenericItem {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    product_category: Option<String>,
    #[serde(default)]
    prime_selling_price: Option<u64>,
    #[serde(default)]
    parent_name: Option<String>,
    #[serde(default)]
    tradable: bool,
    #[serde(default)]
    type_name: Option<String>,
    #[serde(default)]
    level_stats: SeqLen,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRelic {
    #[serde(default)]
    era: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    reward_manifest: Option<String>,
    #[serde(default)]
    vaulted_at: Option<IgnoredAny>,
    #[serde(default)]
    product_category: Option<String>,
    #[serde(default)]
    prime_selling_price: Option<u64>,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Deserialize)]
struct RawIngredient {
    #[serde(rename = "ItemType", default)]
    item_type: Option<String>,
    #[serde(rename = "ItemCount", default)]
    item_count: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRecipe {
    #[serde(default)]
    result_type: Option<String>,
    #[serde(default)]
    tradable: bool,
    #[serde(default)]
    prime_selling_price: Option<u64>,
    #[serde(default)]
    ingredients: Vec<RawIngredient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRewardEntry {
    #[serde(rename = "type", default)]
    item_type: Option<String>,
    #[serde(default)]
    rarity: Option<String>,
    #[serde(default)]
    item_count: Option<u64>,
}

enum ParsedExport {
    Generic(AHashMap<String, RawGenericItem>),
    Weapons(AHashMap<String, RawWeapon>),
    Relics(AHashMap<String, RawRelic>),
    Recipes(AHashMap<String, RawRecipe>),
}

/// Tolerantly deserializes a borrowed string or skips any non-string JSON value.
struct MaybeStr<'a>(Option<Cow<'a, str>>);

impl<'de: 'a, 'a> Deserialize<'de> for MaybeStr<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MaybeStr<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> std::result::Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Borrowed(v))))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Owned(v.to_owned()))))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(MaybeStr(Some(Cow::Owned(v))))
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> { Ok(MaybeStr(None)) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MaybeStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MaybeStr(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// Parses `dict.en.json` borrowing keys and unescaped values directly from `bytes`.
fn parse_dict_borrowed<'a>(bytes: &'a [u8]) -> Result<AHashMap<Cow<'a, str>, Cow<'a, str>>> {
    struct DictVisitor;
    impl<'de> Visitor<'de> for DictVisitor {
        type Value = AHashMap<Cow<'de, str>, Cow<'de, str>>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object mapping keys to strings")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> std::result::Result<Self::Value, M::Error> {
            let mut map = AHashMap::with_capacity(access.size_hint().unwrap_or(36_000));
            while let Some(k) = access.next_key::<Cow<'de, str>>()? {
                if let Some(v) = access.next_value::<MaybeStr<'de>>()?.0 {
                    map.insert(k, v);
                }
            }
            Ok(map)
        }
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    de.deserialize_map(DictVisitor).context("parse dict.en.json")
}

/// Parses only the requested keys from `dict.en.json`, skipping everything else.
pub(crate) fn parse_dict_subset(bytes: &[u8], wanted: &AHashSet<String>) -> Result<AHashMap<String, String>> {
    struct SubsetVisitor<'a>(&'a AHashSet<String>);
    impl<'de> Visitor<'de> for SubsetVisitor<'_> {
        type Value = AHashMap<String, String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> std::result::Result<Self::Value, M::Error> {
            let mut map = AHashMap::with_capacity(self.0.len());
            while let Some(k) = access.next_key::<Cow<'de, str>>()? {
                if self.0.contains(k.as_ref()) {
                    if let Some(v) = access.next_value::<Option<String>>()? {
                        map.insert(k.into_owned(), v);
                    }
                } else {
                    access.next_value::<IgnoredAny>()?;
                }
            }
            Ok(map)
        }
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    de.deserialize_map(SubsetVisitor(wanted))
        .context("parse dict.en.json subset")
}

/// Parses `ExportRewards.json`, skipping all non-relic reward manifests with zero allocations.
fn parse_relic_rewards(
    bytes: &[u8],
    manifests: &AHashSet<&str>,
) -> Result<AHashMap<String, Vec<Reward>>> {
    struct RewardsSeed<'a>(&'a AHashSet<&'a str>);
    impl<'de> DeserializeSeed<'de> for RewardsSeed<'_> {
        type Value = AHashMap<String, Vec<Reward>>;
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<Self::Value, D::Error> {
            struct RewardsVisitor<'a>(&'a AHashSet<&'a str>);
            impl<'de> Visitor<'de> for RewardsVisitor<'_> {
                type Value = AHashMap<String, Vec<Reward>>;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("ExportRewards object")
                }
                fn visit_map<M: MapAccess<'de>>(
                    self,
                    mut access: M,
                ) -> std::result::Result<Self::Value, M::Error> {
                    let mut out = AHashMap::with_capacity(self.0.len());
                    while let Some(key) = access.next_key::<Cow<'de, str>>()? {
                        if !self.0.contains(key.as_ref()) {
                            access.next_value::<IgnoredAny>()?;
                            continue;
                        }
                        let tiers: Vec<Vec<RawRewardEntry>> = access.next_value()?;
                        let mut list = Vec::with_capacity(8);
                        for tier in tiers {
                            for e in tier {
                                let Some(rarity) = e.rarity.as_deref().and_then(|r| match r {
                                    "COMMON" => Some(Rarity::Common),
                                    "UNCOMMON" => Some(Rarity::Uncommon),
                                    "RARE" | "LEGENDARY" => Some(Rarity::Rare),
                                    _ => None,
                                }) else {
                                    continue;
                                };
                                let Some(raw_path) = e.item_type else { continue };
                                let path = raw_path.replacen("/Lotus/StoreItems/", "/Lotus/", 1);
                                list.push(Reward {
                                    path,
                                    rarity,
                                    count: e.item_count.unwrap_or(1),
                                });
                            }
                        }
                        out.insert(key.into_owned(), list);
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_map(RewardsVisitor(self.0))
        }
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    RewardsSeed(manifests)
        .deserialize(&mut de)
        .context("parse ExportRewards.json")
}

fn cache_source_paths() -> Vec<PathBuf> {
    let dir = cache_dir();
    let mut paths = Vec::with_capacity(EXPORTS.len() + 2);
    paths.push(dir.join(format!("{DICT}.json")));
    for &e in EXPORTS {
        paths.push(dir.join(format!("{e}.json")));
    }
    paths.push(dir.join("ExportRewards.json"));
    paths
}

impl Catalog {
    fn bin_cache_path() -> PathBuf {
        cache_dir().join("catalog.bin")
    }

    fn load_bin(expected_fp: u64) -> Option<Self> {
        let mut head = [0u8; 16];
        head[0..4].copy_from_slice(CACHE_MAGIC);
        head[4..8].copy_from_slice(&CACHE_VERSION.to_le_bytes());
        head[8..16].copy_from_slice(&expected_fp.to_le_bytes());
        let bytes = bincache::read_if_header(&Self::bin_cache_path(), &head)?;
        let mut r = bincache::Reader::new(&bytes);
        r.take(16)?;

        let n_items = r.len()?;
        let mut items = AHashMap::with_capacity(n_items);
        for _ in 0..n_items {
            let k = r.string()?;
            let name = r.string()?;
            let tradable = r.bool()?;
            let kind = item_kind_from_u8(r.u8()?)?;
            let max_rank = r.opt_u64()?;
            let icon = r.opt_string()?;
            items.insert(k, ItemInfo { name, tradable, kind, max_rank, icon });
        }

        let n_relics = r.len()?;
        let mut relics = AHashMap::with_capacity(n_relics);
        for _ in 0..n_relics {
            let k = r.string()?;
            let base = r.string()?;
            let title = r.string()?;
            let era = r.string()?;
            let refinement = Refinement::from_u8(r.u8()?)?;
            let manifest = r.string()?;
            let vaulted = r.bool()?;
            relics.insert(k, RelicInfo { base, title, era, refinement, manifest, vaulted });
        }

        let n_rewards = r.len()?;
        let mut rewards = AHashMap::with_capacity(n_rewards);
        for _ in 0..n_rewards {
            let k = r.string()?;
            let len = r.len()?;
            let mut list = Vec::with_capacity(len);
            for _ in 0..len {
                let path = r.string()?;
                let rarity = Rarity::from_u8(r.u8()?)?;
                let count = r.u64()?;
                list.push(Reward { path, rarity, count });
            }
            rewards.insert(k, list);
        }

        let n_ducats = r.len()?;
        let mut ducats = AHashMap::with_capacity(n_ducats);
        for _ in 0..n_ducats {
            let k = r.string()?;
            let v = r.u64()?;
            ducats.insert(k, v);
        }

        let n_drops = r.len()?;
        let mut drops_from = AHashMap::with_capacity(n_drops);
        for _ in 0..n_drops {
            let k = r.string()?;
            let len = r.len()?;
            let mut list = Vec::with_capacity(len);
            for _ in 0..len {
                let title = r.string()?;
                let rarity = Rarity::from_u8(r.u8()?)?;
                list.push((title, rarity));
            }
            drops_from.insert(k, list);
        }

        let n_sets = r.len()?;
        let mut sets = Vec::with_capacity(n_sets);
        for _ in 0..n_sets {
            let result = r.string()?;
            let blueprint = r.string()?;
            let kind = set_kind_from_u8(r.u8()?)?;
            let n_parts = r.len()?;
            let mut parts = Vec::with_capacity(n_parts);
            for _ in 0..n_parts {
                let path = r.string()?;
                let built = r.opt_string()?;
                let needed = r.u64()?;
                parts.push(SetPartDef { path, built, needed });
            }
            sets.push(SetDef { result, blueprint, parts, kind });
        }

        let n_weapons = r.len()?;
        let mut weapons = Vec::with_capacity(n_weapons);
        for _ in 0..n_weapons {
            weapons.push(Weapon::read_bin(&mut r)?);
        }
        let incarnon_weapons = r.len()?;
        let rank40_weapons = r.len()?;

        if !r.is_eof() {
            return None;
        }
        Some(Self {
            items,
            relics,
            rewards,
            ducats,
            drops_from: Arc::new(drops_from),
            sets,
            weapons,
            incarnon_weapons,
            rank40_weapons,
        })
    }

    fn save_bin(&self, fp: u64) {
        let mut w = bincache::Writer::with_capacity(2 << 20);
        w.buf_magic_header(fp);

        w.len(self.items.len());
        for (k, v) in &self.items {
            w.str(k);
            w.str(&v.name);
            w.bool(v.tradable);
            w.u8(item_kind_to_u8(v.kind));
            w.opt_u64(v.max_rank);
            w.opt_str(v.icon.as_deref());
        }

        w.len(self.relics.len());
        for (k, v) in &self.relics {
            w.str(k);
            w.str(&v.base);
            w.str(&v.title);
            w.str(&v.era);
            w.u8(v.refinement as u8);
            w.str(&v.manifest);
            w.bool(v.vaulted);
        }

        w.len(self.rewards.len());
        for (k, list) in &self.rewards {
            w.str(k);
            w.len(list.len());
            for rw in list {
                w.str(&rw.path);
                w.u8(rw.rarity as u8);
                w.u64(rw.count);
            }
        }

        w.len(self.ducats.len());
        for (k, &v) in &self.ducats {
            w.str(k);
            w.u64(v);
        }

        w.len(self.drops_from.len());
        for (k, list) in self.drops_from.as_ref() {
            w.str(k);
            w.len(list.len());
            for (title, rarity) in list {
                w.str(title);
                w.u8(*rarity as u8);
            }
        }

        w.len(self.sets.len());
        for s in &self.sets {
            w.str(&s.result);
            w.str(&s.blueprint);
            w.u8(set_kind_to_u8(s.kind));
            w.len(s.parts.len());
            for p in &s.parts {
                w.str(&p.path);
                w.opt_str(p.built.as_deref());
                w.u64(p.needed);
            }
        }

        w.len(self.weapons.len());
        for wp in &self.weapons {
            wp.write_bin(&mut w);
        }
        w.len(self.incarnon_weapons);
        w.len(self.rank40_weapons);

        bincache::write_atomic(&Self::bin_cache_path(), &w.into_bytes());
    }

    pub fn load(refresh: bool) -> Result<Self> {
        let source_paths = cache_source_paths();
        if !refresh {
            let fp = bincache::fingerprint(&source_paths);
            if let Some(cached) = Self::load_bin(fp) {
                return Ok(cached);
            }
        }

        // Load dict bytes, all exports, and ExportRewards raw bytes in parallel.
        let mut dict_bytes_res: Option<Result<Vec<u8>>> = None;
        let mut rewards_bytes_res: Option<Result<Vec<u8>>> = None;
        let mut export_results: Vec<Option<Result<ParsedExport>>> =
            (0..EXPORTS.len()).map(|_| None).collect();

        // Split work across parallel worker threads.
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4);
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let total_tasks = EXPORTS.len() + 2; // 0 = dict bytes, 1 = rewards bytes, 2.. = EXPORTS
        let results_mutex = std::sync::Mutex::new((
            &mut dict_bytes_res,
            &mut rewards_bytes_res,
            &mut export_results,
        ));

        std::thread::scope(|s| {
            for _ in 0..workers {
                let next_idx = &next_idx;
                let results_mutex = &results_mutex;
                s.spawn(move || loop {
                    let task = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if task >= total_tasks {
                        break;
                    }
                    if task == 0 {
                        let res = read_export_bytes(DICT, refresh);
                        *results_mutex.lock().unwrap().0 = Some(res);
                    } else if task == 1 {
                        let res = read_export_bytes("ExportRewards", refresh);
                        *results_mutex.lock().unwrap().1 = Some(res);
                    } else {
                        let idx = task - 2;
                        let name = EXPORTS[idx];
                        let res = read_export_bytes(name, refresh).and_then(|bytes| match name {
                            "ExportWeapons" => serde_json::from_slice(&bytes)
                                .map(ParsedExport::Weapons)
                                .with_context(|| format!("parse {name}.json")),
                            "ExportRelics" => serde_json::from_slice(&bytes)
                                .map(ParsedExport::Relics)
                                .with_context(|| format!("parse {name}.json")),
                            "ExportRecipes" => serde_json::from_slice(&bytes)
                                .map(ParsedExport::Recipes)
                                .with_context(|| format!("parse {name}.json")),
                            _ => serde_json::from_slice(&bytes)
                                .map(ParsedExport::Generic)
                                .with_context(|| format!("parse {name}.json")),
                        });
                        results_mutex.lock().unwrap().2[idx] = Some(res);
                    }
                });
            }
        });

        let dict_bytes = dict_bytes_res.unwrap()?;
        let dict = parse_dict_borrowed(&dict_bytes)?;
        let rewards_bytes = rewards_bytes_res.unwrap()?;
        let tr = |key: &str| -> Option<String> { dict.get(key).map(|s| strip_tags(s)) };

        let mut items: AHashMap<String, ItemInfo> = AHashMap::with_capacity(20_000);
        let mut relics: AHashMap<String, RelicInfo> = AHashMap::with_capacity(3_500);
        let mut ducats: AHashMap<String, u64> = AHashMap::with_capacity(1_000);
        let mut recipes: AHashMap<String, RawRecipe> = AHashMap::new();
        let mut kinds: AHashMap<String, &'static str> = AHashMap::with_capacity(1_200);
        let mut weapons: Vec<Weapon> = Vec::with_capacity(800);
        let mut genesis: Vec<String> = Vec::new();

        for (&export, slot) in EXPORTS.iter().zip(export_results) {
            let parsed = match slot.unwrap() {
                Ok(d) => d,
                Err(e) if export != "ExportResources" => {
                    eprintln!("skipping {export}: {e:#}");
                    continue;
                }
                Err(e) => return Err(e),
            };
            match parsed {
                ParsedExport::Recipes(map) => {
                    recipes = map;
                }
                ParsedExport::Relics(map) => {
                    for (path, v) in map {
                        if let Some(k) = product_kind(
                            export,
                            v.product_category.as_deref().unwrap_or(""),
                        ) {
                            kinds.insert(path.clone(), k);
                        }
                        if let Some(d) = v.prime_selling_price {
                            ducats.insert(path.clone(), d);
                        }
                        let name = if let Some(r) = relic_info(&path, &v) {
                            let name = format!("{} Relic ({})", r.title, r.refinement.label());
                            relics.insert(path.clone(), r);
                            name
                        } else {
                            String::new()
                        };
                        items.insert(
                            path,
                            ItemInfo {
                                name,
                                tradable: true,
                                kind: Some("Relics"),
                                max_rank: None,
                                icon: v.icon,
                            },
                        );
                    }
                }
                ParsedExport::Weapons(map) => {
                    for (path, v) in map {
                        if let Some(k) = product_kind(
                            export,
                            v.product_category.as_deref().unwrap_or(""),
                        ) {
                            kinds.insert(path.clone(), k);
                        }
                        if let Some(d) = v.prime_selling_price {
                            ducats.insert(path.clone(), d);
                        }
                        let name = v.name.as_deref().and_then(&tr).unwrap_or_default();
                        if let Some(w) = weapons::parse_raw(&path, &v, name.clone()) {
                            weapons.push(w);
                        }
                        items.insert(
                            path,
                            ItemInfo {
                                name,
                                tradable: v.tradable,
                                kind: None,
                                max_rank: None,
                                icon: v.icon,
                            },
                        );
                    }
                }
                ParsedExport::Generic(map) => {
                    for (path, v) in map {
                        if let Some(k) = product_kind(
                            export,
                            v.product_category.as_deref().unwrap_or(""),
                        ) {
                            kinds.insert(path.clone(), k);
                        }
                        if let Some(d) = v.prime_selling_price {
                            ducats.insert(path.clone(), d);
                        }
                        let name = v.name.as_deref().and_then(&tr).unwrap_or_default();
                        let is_prime_part =
                            export == "ExportResources" && v.prime_selling_price.is_some();
                        let kind = match export {
                            "ExportArcanes" => Some("Arcanes"),
                            _ if is_prime_part => Some("Prime parts"),
                            _ => None,
                        };
                        let tradable = match export {
                            "ExportArcanes" => true,
                            "ExportResources" => {
                                v.prime_selling_price.is_some()
                                    || v.parent_name
                                        .as_deref()
                                        .is_some_and(|p| p.contains("FusionTreasure"))
                            }
                            _ => v.tradable,
                        };
                        let key = match (export, v.type_name) {
                            ("ExportBoosters", Some(t)) => t,
                            _ => path,
                        };
                        let max_rank = if export == "ExportArcanes" && v.level_stats.0 > 0 {
                            Some(v.level_stats.0 as u64 - 1)
                        } else {
                            None
                        };
                        if export == "ExportResources" && key.contains("/IncarnonAdapters/") {
                            genesis.push(name.clone());
                        }
                        items.insert(
                            key,
                            ItemInfo {
                                name,
                                tradable,
                                kind,
                                max_rank,
                                icon: v.icon,
                            },
                        );
                    }
                }
            }
        }

        let bp_fmt = tr("/Lotus/Language/Items/BlueprintAndItem")
            .unwrap_or_else(|| "|ITEM| Blueprint".into());
        for (path, v) in &recipes {
            let result = v.result_type.as_deref().unwrap_or("");
            let result_name: Cow<'_, str> = items
                .get(result)
                .map(|i| i.name.as_str())
                .filter(|n| !n.is_empty())
                .map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(pretty_path(result)));
            let ducat_value = v.prime_selling_price;
            if let Some(d) = ducat_value {
                ducats.insert(path.clone(), d);
            }
            items.insert(
                path.clone(),
                ItemInfo {
                    name: bp_fmt.replace("|ITEM|", &result_name),
                    tradable: v.tradable,
                    kind: ducat_value.map(|_| "Prime parts"),
                    max_rank: None,
                    icon: None,
                },
            );
        }

        let needed_manifests: AHashSet<&str> =
            relics.values().map(|r| r.manifest.as_str()).collect();
        let rewards = parse_relic_rewards(&rewards_bytes, &needed_manifests)?;

        let mut drops_from: AHashMap<String, Vec<(String, Rarity)>> = AHashMap::with_capacity(1_000);
        for info in relics.values() {
            if info.refinement != Refinement::Intact {
                continue;
            }
            if let Some(list) = rewards.get(&info.manifest) {
                for d in list {
                    if let Some(v) = drops_from.get_mut(&d.path) {
                        v.push((info.title.clone(), d.rarity));
                    } else {
                        drops_from.insert(d.path.clone(), vec![(info.title.clone(), d.rarity)]);
                    }
                }
            }
        }
        for list in drops_from.values_mut() {
            list.sort_unstable();
            list.dedup();
        }

        let sets = prime_sets(&recipes, &ducats, &kinds);
        weapons::mark_genesis(&mut weapons, &genesis);
        let incarnon_weapons = weapons.iter().filter(|w| w.incarnon.is_some()).count();
        let rank40_weapons = weapons.iter().filter(|w| w.max_rank >= 40).count();

        let catalog = Self {
            items,
            relics,
            rewards,
            ducats,
            drops_from: Arc::new(drops_from),
            sets,
            weapons,
            incarnon_weapons,
            rank40_weapons,
        };
        let fp = bincache::fingerprint(&source_paths);
        catalog.save_bin(fp);
        Ok(catalog)
    }

    pub fn weapons(&self) -> &[Weapon] {
        &self.weapons
    }

    pub fn weapon_counts(&self) -> (usize, usize) {
        (self.incarnon_weapons, self.rank40_weapons)
    }

    pub fn relic(&self, path: &str) -> Option<&RelicInfo> {
        self.relics.get(path)
    }

    pub fn rewards(&self, manifest: &str) -> &[Reward] {
        self.rewards.get(manifest).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn drops_from_map(&self) -> Arc<AHashMap<String, Vec<(String, Rarity)>>> {
        Arc::clone(&self.drops_from)
    }

    /// Every reward of every relic, with repeats.
    pub fn all_rewards(&self) -> impl Iterator<Item = &Reward> {
        self.rewards.values().flatten()
    }

    /// The English name of every relic reward, mapped to its path.
    pub fn reward_paths_by_name(&self) -> AHashMap<String, String> {
        let mut out = AHashMap::with_capacity(800);
        for r in self.all_rewards() {
            let name = self.name(&r.path);
            if !out.contains_key(name.as_ref()) {
                out.insert(name.into_owned(), r.path.clone());
            }
        }
        out
    }

    pub fn sets(&self) -> &[SetDef] {
        &self.sets
    }

    pub fn ducats(&self, path: &str) -> Option<u64> {
        self.ducats.get(path).copied()
    }

    /// Zero-clone lookup of catalog metadata for `path`.
    pub fn info(&self, path: &str) -> Option<&ItemInfo> {
        self.items.get(path)
    }

    /// Zero-clone display name lookup for `path`, falling back to `pretty_path`.
    pub fn name<'a>(&'a self, path: &'a str) -> Cow<'a, str> {
        match self.items.get(path) {
            Some(i) if !i.name.is_empty() => Cow::Borrowed(&i.name),
            _ => Cow::Owned(pretty_path(path)),
        }
    }

    #[cfg(test)]
    pub fn contains(&self, path: &str) -> bool {
        self.items.contains_key(path)
    }
}

impl bincache::Writer {
    fn buf_magic_header(&mut self, fp: u64) {
        for &b in CACHE_MAGIC {
            self.u8(b);
        }
        self.u32(CACHE_VERSION);
        self.u64(fp);
    }
}

/// Group of a warframe, weapon or companion, for the prime set filter.
fn product_kind(export: &str, category: &str) -> Option<&'static str> {
    Some(match (export, category) {
        ("ExportWarframes", "SpaceSuits") => "Archwings",
        ("ExportWarframes", _) => "Warframes",
        ("ExportSentinels", _) => "Companions",
        ("ExportWeapons", "LongGuns") => "Primary",
        ("ExportWeapons", "Pistols") => "Secondary",
        ("ExportWeapons", "Melee") => "Melee",
        ("ExportWeapons", "SpaceGuns") => "Arch-guns",
        ("ExportWeapons", "SpaceMelee") => "Arch-melee",
        ("ExportWeapons", "SentinelWeapons") => "Companion weapons",
        _ => return None,
    })
}

/// Prime sets, read from the recipes. A main blueprint has a ducat value and
/// takes at least one prime part: a part with a ducat value, a component whose
/// blueprint has one, or another prime item (Akbronco Prime takes two Bronco Primes).
fn prime_sets(
    recipes: &AHashMap<String, RawRecipe>,
    ducats: &AHashMap<String, u64>,
    kinds: &AHashMap<String, &'static str>,
) -> Vec<SetDef> {
    // Built component -> its blueprint, for blueprints worth ducats.
    let blueprint_of: AHashMap<&str, &str> = recipes
        .iter()
        .filter(|(path, _)| ducats.contains_key(path.as_str()))
        .filter_map(|(path, v)| Some((v.result_type.as_deref()?, path.as_str())))
        .collect();
    fn ingredients(v: &RawRecipe) -> Vec<(&str, u64)> {
        let mut out: Vec<(&str, u64)> = Vec::with_capacity(v.ingredients.len());
        for i in &v.ingredients {
            let Some(path) = i.item_type.as_deref() else { continue };
            let n = i.item_count.unwrap_or(1);
            match out.iter_mut().find(|(p, _)| *p == path) {
                Some((_, c)) => *c += n,
                None => out.push((path, n)),
            }
        }
        out
    }

    let mut sets: Vec<SetDef> = Vec::with_capacity(180);
    for (path, v) in recipes {
        if !ducats.contains_key(path) {
            continue;
        }
        let Some(result) = v.result_type.as_deref() else { continue };
        let parts: Vec<SetPartDef> = ingredients(v)
            .into_iter()
            .filter_map(|(ing, needed)| {
                if kinds.contains_key(ing) {
                    None
                } else if let Some(bp) = blueprint_of.get(ing) {
                    Some(SetPartDef {
                        path: (*bp).to_owned(),
                        built: Some(ing.to_owned()),
                        needed,
                    })
                } else if ducats.contains_key(ing) {
                    Some(SetPartDef {
                        path: ing.to_owned(),
                        built: None,
                        needed,
                    })
                } else {
                    None
                }
            })
            .collect();
        if parts.is_empty() {
            continue;
        }
        sets.push(SetDef {
            result: result.to_owned(),
            blueprint: path.clone(),
            parts,
            kind: kinds.get(result).copied().unwrap_or("Other"),
        });
    }

    // A prime item can be a part of another set; add those now that all sets are known.
    let results: AHashSet<&str> = sets.iter().map(|s| s.result.as_str()).collect();
    let mut extras: Vec<(usize, Vec<SetPartDef>)> = Vec::new();
    for (idx, set) in sets.iter().enumerate() {
        let mut add = Vec::new();
        for (ing, needed) in ingredients(&recipes[&set.blueprint]) {
            if results.contains(ing) {
                add.push(SetPartDef {
                    path: ing.to_owned(),
                    built: None,
                    needed,
                });
            }
        }
        if !add.is_empty() {
            extras.push((idx, add));
        }
    }
    for (idx, add) in extras {
        sets[idx].parts.extend(add);
    }
    sets
}

fn relic_info(path: &str, v: &RawRelic) -> Option<RelicInfo> {
    let refinement = Refinement::from_quality(v.quality.as_deref()?)?;
    let suffix = match refinement {
        Refinement::Intact => "Bronze",
        Refinement::Exceptional => "Silver",
        Refinement::Flawless => "Gold",
        Refinement::Radiant => "Platinum",
    };
    let era = v.era.clone().unwrap_or_default();
    let category = v.category.as_deref().unwrap_or("");
    Some(RelicInfo {
        base: path.strip_suffix(suffix).unwrap_or(path).to_owned(),
        title: format!("{era} {category}"),
        era,
        refinement,
        manifest: v.reward_manifest.clone()?,
        vaulted: v.vaulted_at.is_some(),
    })
}

/// Drops markup tags such as "<ARCHWING> " that the game turns into icons.
pub fn strip_tags(s: &str) -> String {
    if !s.as_bytes().contains(&b'<') {
        return s.trim().to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else { break };
        out.push_str(&rest[..open]);
        rest = rest[open + close + 1..].trim_start();
    }
    out.push_str(rest);
    let end = out.trim_end().len();
    out.truncate(end);
    let start = out.len() - out.trim_start().len();
    if start > 0 {
        out.drain(..start);
    }
    out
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
