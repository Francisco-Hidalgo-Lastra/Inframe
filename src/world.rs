//! The live world state from Warframe's servers: void fissures, sorties,
//! Baro Ki'Teer, invasions and the open world cycles. Node, mission and
//! faction names come from the public export.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result};
use serde::Deserialize;

use crate::bincache;
use crate::catalog::{self, DICT};

const WORLD_STATE_URL: &str = "https://api.warframe.com/cdn/worldState.php";
const NAMES_MAGIC: &[u8; 4] = b"IFWN";
const NAMES_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    Lith,
    Meso,
    Neo,
    Axi,
    Requiem,
    Omnia,
}

impl Tier {
    pub const ALL: [Tier; 6] = [
        Tier::Lith,
        Tier::Meso,
        Tier::Neo,
        Tier::Axi,
        Tier::Requiem,
        Tier::Omnia,
    ];

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "VoidT1" => Self::Lith,
            "VoidT2" => Self::Meso,
            "VoidT3" => Self::Neo,
            "VoidT4" => Self::Axi,
            "VoidT5" => Self::Requiem,
            "VoidT6" => Self::Omnia,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Lith => "Lith",
            Self::Meso => "Meso",
            Self::Neo => "Neo",
            Self::Axi => "Axi",
            Self::Requiem => "Requiem",
            Self::Omnia => "Omnia",
        }
    }

    /// Whether a relic of this era can be opened in a fissure of this tier.
    /// Omnia fissures take relics of every era.
    pub fn takes(self, era: &str) -> bool {
        self == Self::Omnia || self.label() == era
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FissureKind {
    Normal,
    SteelPath,
    /// Railjack void storm.
    Storm,
}

/// A node of the star chart with its names.
#[derive(Clone, Debug, Default)]
pub struct Place {
    pub node: String,
    pub planet: String,
}

pub struct Fissure {
    pub tier: Tier,
    pub kind: FissureKind,
    pub mission: String,
    pub place: Place,
    pub faction: String,
    /// Enemy levels of the node, with Steel Path's 100 added.
    pub levels: Option<(u32, u32)>,
    pub expiry: i64,
}

pub struct SortieMission {
    pub mission: String,
    pub place: Place,
    /// Sorties have one condition per mission; archon hunts have none.
    pub modifier: Option<String>,
}

pub struct Sortie {
    pub boss: String,
    pub missions: Vec<SortieMission>,
    pub expiry: i64,
}

pub struct TraderItem {
    /// Game path of the item, without "/StoreItems".
    pub path: String,
    pub ducats: u64,
    pub credits: u64,
}

pub struct Trader {
    pub place: Place,
    pub activation: i64,
    pub expiry: i64,
    pub items: Vec<TraderItem>,
}

pub struct Invasion {
    pub place: Place,
    pub attacker: String,
    pub defender: String,
    /// Rewards as game path and count. Infested attackers give none.
    pub attacker_reward: Vec<(String, u64)>,
    pub defender_reward: Vec<(String, u64)>,
    /// Share of the progress bar the attacker holds, from 0 to 1.
    pub attacker_share: f32,
}

pub struct Cycle {
    pub place: &'static str,
    pub state: &'static str,
    pub ends: i64,
}

pub struct World {
    pub fissures: Vec<Fissure>,
    pub sortie: Option<Sortie>,
    pub archon: Option<Sortie>,
    pub trader: Option<Trader>,
    pub invasions: Vec<Invasion>,
    /// When the Plains of Eidolon bounties end, which ends their night too.
    cetus_end: Option<i64>,
}

/// Current time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as i64
}

struct NodeInfo {
    place: Place,
    mission: String,
    faction: String,
    levels: Option<(u32, u32)>,
}

/// Names of nodes, mission types and factions.
pub struct Names {
    nodes: AHashMap<String, NodeInfo>,
    missions: AHashMap<String, String>,
    factions: AHashMap<String, String>,
}

/// The export writes some names in capitals ("MOBILE DEFENSE"). Those get
/// title case; names with lower case letters stay as they are.
fn tidy(s: &str) -> String {
    if s.chars().any(|c| c.is_lowercase()) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    for (i, w) in s.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut c = w.chars();
        if let Some(f) = c.next() {
            out.push(f);
            for ch in c {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// "MT_MOBILE_DEFENSE" becomes "Mobile Defense", for codes the export lacks.
fn pretty_code(code: &str) -> String {
    let rest = code.split_once('_').map_or(code, |(_, r)| r);
    tidy(&rest.replace('_', " "))
}

#[derive(Deserialize)]
struct RawNamed {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRegion {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    system_name: Option<String>,
    #[serde(default)]
    mission_name: Option<String>,
    #[serde(default)]
    faction: Option<String>,
    #[serde(default)]
    min_enemy_level: Option<u64>,
    #[serde(default)]
    max_enemy_level: Option<u64>,
}

fn names_source_paths() -> [PathBuf; 4] {
    let dir = catalog::cache_dir();
    [
        dir.join(format!("{DICT}.json")),
        dir.join("ExportMissionTypes.json"),
        dir.join("ExportFactions.json"),
        dir.join("ExportRegions.json"),
    ]
}

impl Names {
    fn bin_cache_path() -> PathBuf {
        catalog::cache_dir().join("world_names.bin")
    }

    fn load_bin(expected_fp: u64) -> Option<Self> {
        let mut head = [0u8; 16];
        head[0..4].copy_from_slice(NAMES_MAGIC);
        head[4..8].copy_from_slice(&NAMES_VERSION.to_le_bytes());
        head[8..16].copy_from_slice(&expected_fp.to_le_bytes());
        let bytes = bincache::read_if_header(&Self::bin_cache_path(), &head)?;
        let mut r = bincache::Reader::new(&bytes);
        r.take(16)?;
        let n_missions = r.len()?;
        let mut missions = AHashMap::with_capacity(n_missions);
        for _ in 0..n_missions {
            missions.insert(r.string()?, r.string()?);
        }
        let n_factions = r.len()?;
        let mut factions = AHashMap::with_capacity(n_factions);
        for _ in 0..n_factions {
            factions.insert(r.string()?, r.string()?);
        }
        let n_nodes = r.len()?;
        let mut nodes = AHashMap::with_capacity(n_nodes);
        for _ in 0..n_nodes {
            let id = r.string()?;
            let node = r.string()?;
            let planet = r.string()?;
            let mission = r.string()?;
            let faction = r.string()?;
            let levels = match r.u8()? {
                0 => None,
                1 => Some((r.u32()?, r.u32()?)),
                _ => return None,
            };
            nodes.insert(
                id,
                NodeInfo {
                    place: Place { node, planet },
                    mission,
                    faction,
                    levels,
                },
            );
        }
        if !r.is_eof() {
            return None;
        }
        Some(Self {
            nodes,
            missions,
            factions,
        })
    }

    fn save_bin(&self, fp: u64) {
        let mut w = bincache::Writer::with_capacity(64 << 10);
        for &b in NAMES_MAGIC {
            w.u8(b);
        }
        w.u32(NAMES_VERSION);
        w.u64(fp);
        w.len(self.missions.len());
        for (k, v) in &self.missions {
            w.str(k);
            w.str(v);
        }
        w.len(self.factions.len());
        for (k, v) in &self.factions {
            w.str(k);
            w.str(v);
        }
        w.len(self.nodes.len());
        for (id, n) in &self.nodes {
            w.str(id);
            w.str(&n.place.node);
            w.str(&n.place.planet);
            w.str(&n.mission);
            w.str(&n.faction);
            match n.levels {
                Some((lo, hi)) => {
                    w.u8(1);
                    w.u32(lo);
                    w.u32(hi);
                }
                None => w.u8(0),
            }
        }
        bincache::write_atomic(&Self::bin_cache_path(), &w.into_bytes());
    }

    pub fn load(refresh: bool) -> Result<Self> {
        let sources = names_source_paths();
        if !refresh {
            let fp = bincache::fingerprint(&sources);
            if let Some(cached) = Self::load_bin(fp) {
                return Ok(cached);
            }
        }

        let (dict_bytes, raw_missions, raw_factions, raw_regions) = std::thread::scope(|s| {
            let t_dict = s.spawn(|| catalog::read_export_bytes(DICT, refresh));
            let t_m = s.spawn(|| {
                let b = catalog::read_export_bytes("ExportMissionTypes", refresh)?;
                serde_json::from_slice::<AHashMap<String, RawNamed>>(&b)
                    .context("parse ExportMissionTypes.json")
            });
            let t_f = s.spawn(|| {
                let b = catalog::read_export_bytes("ExportFactions", refresh)?;
                serde_json::from_slice::<AHashMap<String, RawNamed>>(&b)
                    .context("parse ExportFactions.json")
            });
            let t_r = s.spawn(|| {
                let b = catalog::read_export_bytes("ExportRegions", refresh)?;
                serde_json::from_slice::<AHashMap<String, RawRegion>>(&b)
                    .context("parse ExportRegions.json")
            });
            (
                t_dict.join().unwrap(),
                t_m.join().unwrap(),
                t_f.join().unwrap(),
                t_r.join().unwrap(),
            )
        });
        let dict_bytes = dict_bytes?;
        let raw_missions = raw_missions?;
        let raw_factions = raw_factions?;
        let raw_regions = raw_regions?;

        // Collect only the ~400 dictionary keys needed so we skip 99% of dict.en.json.
        let mut wanted = AHashSet::with_capacity(600);
        for v in raw_missions.values().chain(raw_factions.values()) {
            if let Some(k) = &v.name {
                wanted.insert(k.clone());
            }
        }
        for v in raw_regions.values() {
            for k in [&v.name, &v.system_name, &v.mission_name].into_iter().flatten() {
                wanted.insert(k.clone());
            }
        }
        let dict = catalog::parse_dict_subset(&dict_bytes, &wanted)?;
        let tr = |k: Option<&str>| -> Option<String> {
            dict.get(k?).map(|s| tidy(&catalog::strip_tags(s)))
        };

        let mut missions = AHashMap::with_capacity(raw_missions.len());
        for (code, v) in raw_missions {
            if let Some(name) = tr(v.name.as_deref()) {
                missions.insert(code, name);
            }
        }
        let mut factions = AHashMap::with_capacity(raw_factions.len());
        for (code, v) in raw_factions {
            if let Some(name) = tr(v.name.as_deref()) {
                factions.insert(code, name);
            }
        }
        let mut nodes = AHashMap::with_capacity(raw_regions.len());
        for (id, v) in raw_regions {
            let info = NodeInfo {
                place: Place {
                    node: tr(v.name.as_deref()).unwrap_or_else(|| id.clone()),
                    planet: tr(v.system_name.as_deref()).unwrap_or_default(),
                },
                mission: tr(v.mission_name.as_deref()).unwrap_or_default(),
                faction: v
                    .faction
                    .as_deref()
                    .and_then(|f| factions.get(f).cloned())
                    .unwrap_or_default(),
                levels: v
                    .min_enemy_level
                    .map(|l| l as u32)
                    .zip(v.max_enemy_level.map(|l| l as u32)),
            };
            nodes.insert(id, info);
        }
        let out = Self {
            nodes,
            missions,
            factions,
        };
        out.save_bin(bincache::fingerprint(&sources));
        Ok(out)
    }

    fn place(&self, node: &str) -> Place {
        match self.nodes.get(node) {
            Some(n) => n.place.clone(),
            // Nodes newer than the export keep their id.
            None => Place {
                node: node.to_owned(),
                planet: String::new(),
            },
        }
    }

    fn mission(&self, code: &str) -> String {
        self.missions
            .get(code)
            .cloned()
            .unwrap_or_else(|| pretty_code(code))
    }

    fn faction(&self, code: &str) -> String {
        self.factions
            .get(code)
            .cloned()
            .unwrap_or_else(|| pretty_code(code))
    }
}

fn boss_name(code: &str) -> String {
    let name = match code.trim_start_matches("SORTIE_BOSS_") {
        "HEK" => "Councilor Vay Hek",
        "RUK" => "General Sargas Ruk",
        "KELA" => "Kela De Thaym",
        "VOR" => "Captain Vor",
        "KRIL" => "Lieutenant Lech Kril",
        "TYL" => "Tyl Regor",
        "JACKAL" => "Jackal",
        "ALAD" => "Alad V",
        "AMBULAS" => "Ambulas",
        "HYENA" => "Hyena Pack",
        "NEF" => "Nef Anyo",
        "RAPTOR" => "Raptors",
        "PHORID" => "Phorid",
        "LEPHANTIS" => "Lephantis",
        "INFALAD" => "Mutalist Alad V",
        "CORRUPTED_VOR" => "Corrupted Vor",
        "AMAR" => "Archon Amar",
        "NIRA" => "Archon Nira",
        "BOREAL" => "Archon Boreal",
        _ => return pretty_code(code.trim_start_matches("SORTIE_")),
    };
    name.to_owned()
}

fn modifier_name(code: &str) -> String {
    let element = |e: &str| format!("Enemy elemental enhancement: {e}");
    let physical = |e: &str| format!("Enemy physical enhancement: {e}");
    match code.trim_start_matches("SORTIE_MODIFIER_") {
        "LOW_ENERGY" => "Energy reduction".into(),
        "IMPACT" => physical("Impact"),
        "SLASH" => physical("Slash"),
        "PUNCTURE" => physical("Puncture"),
        "EXIMUS" => "Eximus stronghold".into(),
        "MAGNETIC" => element("Magnetic"),
        "CORROSIVE" => element("Corrosive"),
        "VIRAL" => element("Viral"),
        "ELECTRICITY" => element("Electricity"),
        "RADIATION" => element("Radiation"),
        "GAS" => element("Gas"),
        "FIRE" => element("Heat"),
        "EXPLOSION" => element("Blast"),
        "FREEZE" => element("Cold"),
        "POISON" | "TOXIN" => element("Toxin"),
        "HAZARD_RADIATION" => "Radiation hazard".into(),
        "HAZARD_MAGNETIC" => "Electromagnetic anomalies".into(),
        "HAZARD_FOG" => "Dense fog".into(),
        "HAZARD_FIRE" => "Fire hazard".into(),
        "HAZARD_ICE" => "Cryogenic leakage".into(),
        "HAZARD_COLD" => "Extreme cold".into(),
        "ARMOR" => "Augmented enemy armor".into(),
        "SHIELDS" => "Enhanced enemy shields".into(),
        "SECONDARY_ONLY" => "Weapon restriction: secondary only".into(),
        "SHOTGUN_ONLY" => "Weapon restriction: shotgun only".into(),
        "SNIPER_ONLY" => "Weapon restriction: sniper only".into(),
        "RIFLE_ONLY" => "Weapon restriction: assault rifle only".into(),
        "MELEE_ONLY" => "Weapon restriction: melee only".into(),
        "BOW_ONLY" => "Weapon restriction: bow only".into(),
        other => pretty_code(&format!("M_{other}")),
    }
}

#[derive(Deserialize)]
struct RawDate {
    #[serde(rename = "$date", default)]
    date: Option<RawNumberLong>,
}

#[derive(Deserialize)]
struct RawNumberLong {
    #[serde(rename = "$numberLong", default)]
    number_long: Option<String>,
}

impl RawDate {
    fn ms(&self) -> Option<i64> {
        self.date.as_ref()?.number_long.as_deref()?.parse().ok()
    }
}

#[derive(Deserialize)]
struct RawWorldState {
    #[serde(rename = "ActiveMissions", default)]
    active_missions: Vec<RawActiveMission>,
    #[serde(rename = "VoidStorms", default)]
    void_storms: Vec<RawVoidStorm>,
    #[serde(rename = "Sorties", default)]
    sorties: Vec<RawSortie>,
    #[serde(rename = "LiteSorties", default)]
    lite_sorties: Vec<RawLiteSortie>,
    #[serde(rename = "VoidTraders", default)]
    void_traders: Vec<RawTrader>,
    #[serde(rename = "Invasions", default)]
    invasions: Vec<RawInvasion>,
    #[serde(rename = "SyndicateMissions", default)]
    syndicate_missions: Vec<RawSyndicateMission>,
}

#[derive(Deserialize)]
struct RawActiveMission {
    #[serde(rename = "Node", default)]
    node: String,
    #[serde(rename = "MissionType", default)]
    mission_type: String,
    #[serde(rename = "Modifier", default)]
    modifier: String,
    #[serde(rename = "Hard", default)]
    hard: bool,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
}

#[derive(Deserialize)]
struct RawVoidStorm {
    #[serde(rename = "Node", default)]
    node: String,
    #[serde(rename = "ActiveMissionTier", default)]
    tier: String,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
}

#[derive(Deserialize)]
struct RawSortie {
    #[serde(rename = "Boss", default)]
    boss: String,
    #[serde(rename = "Variants", default)]
    variants: Vec<RawSortieVariant>,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
}

#[derive(Deserialize)]
struct RawSortieVariant {
    #[serde(rename = "missionType", default)]
    mission_type: String,
    #[serde(default)]
    node: String,
    #[serde(rename = "modifierType", default)]
    modifier_type: String,
}

#[derive(Deserialize)]
struct RawLiteSortie {
    #[serde(rename = "Boss", default)]
    boss: String,
    #[serde(rename = "Missions", default)]
    missions: Vec<RawLiteMission>,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
}

#[derive(Deserialize)]
struct RawLiteMission {
    #[serde(rename = "missionType", default)]
    mission_type: String,
    #[serde(default)]
    node: String,
}

#[derive(Deserialize)]
struct RawTrader {
    #[serde(rename = "Node", default)]
    node: String,
    #[serde(rename = "Activation", default)]
    activation: Option<RawDate>,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
    #[serde(rename = "Manifest", default)]
    manifest: Vec<RawTraderItem>,
}

#[derive(Deserialize)]
struct RawTraderItem {
    #[serde(rename = "ItemType", default)]
    item_type: String,
    #[serde(rename = "PrimePrice", default)]
    prime_price: u64,
    #[serde(rename = "RegularPrice", default)]
    regular_price: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawReward {
    Obj {
        #[serde(rename = "countedItems", default)]
        counted_items: Vec<RawCountedItem>,
        #[serde(default)]
        items: Vec<String>,
    },
    /// Infested invasions pass `[]` for `AttackerReward`.
    Empty(serde::de::IgnoredAny),
}

impl Default for RawReward {
    fn default() -> Self {
        Self::Empty(serde::de::IgnoredAny)
    }
}

#[derive(Deserialize)]
struct RawCountedItem {
    #[serde(rename = "ItemType", default)]
    item_type: String,
    #[serde(rename = "ItemCount", default = "default_one")]
    item_count: u64,
}

fn default_one() -> u64 {
    1
}

#[derive(Deserialize)]
struct RawInvasion {
    #[serde(rename = "Faction", default)]
    faction: String,
    #[serde(rename = "DefenderFaction", default)]
    defender_faction: String,
    #[serde(rename = "Node", default)]
    node: String,
    #[serde(rename = "Count", default)]
    count: f64,
    #[serde(rename = "Goal", default)]
    goal: f64,
    #[serde(rename = "Completed", default)]
    completed: bool,
    #[serde(rename = "AttackerReward", default)]
    attacker_reward: RawReward,
    #[serde(rename = "DefenderReward", default)]
    defender_reward: RawReward,
}

#[derive(Deserialize)]
struct RawSyndicateMission {
    #[serde(rename = "Tag", default)]
    tag: String,
    #[serde(rename = "Expiry", default)]
    expiry: Option<RawDate>,
}

fn raw_rewards(r: RawReward) -> Vec<(String, u64)> {
    match r {
        RawReward::Obj { counted_items, items } => {
            let mut out = Vec::with_capacity(counted_items.len() + items.len());
            for i in counted_items {
                out.push((i.item_type, i.item_count));
            }
            for p in items {
                out.push((p, 1));
            }
            out
        }
        RawReward::Empty(_) => Vec::new(),
    }
}

impl World {
    /// Downloads the world state using typed deserialization (skipping 90%+ unused
    /// JSON fields without allocating a `serde_json::Value` DOM tree).
    pub fn fetch(names: &Names) -> Result<Self> {
        let bytes = catalog::fetch(WORLD_STATE_URL)?;
        Self::parse_bytes(&bytes, names)
    }

    pub fn parse_bytes(bytes: &[u8], names: &Names) -> Result<Self> {
        let raw: RawWorldState =
            serde_json::from_slice(bytes).context("world state is not valid JSON")?;
        Ok(Self::from_raw(raw, names))
    }

    fn from_raw(raw: RawWorldState, names: &Names) -> Self {
        let mut fissures =
            Vec::with_capacity(raw.active_missions.len() + raw.void_storms.len());
        for m in raw.active_missions {
            let (Some(tier), Some(expiry)) = (Tier::parse(&m.modifier), m.expiry.and_then(|d| d.ms()))
            else {
                continue;
            };
            let info = names.nodes.get(&m.node);
            let place = info.map_or_else(
                || Place { node: m.node, planet: String::new() },
                |i| i.place.clone(),
            );
            fissures.push(Fissure {
                tier,
                kind: if m.hard { FissureKind::SteelPath } else { FissureKind::Normal },
                mission: names.mission(&m.mission_type),
                place,
                faction: info.map(|i| i.faction.clone()).unwrap_or_default(),
                levels: info
                    .and_then(|i| i.levels)
                    .map(|(lo, hi)| if m.hard { (lo + 100, hi + 100) } else { (lo, hi) }),
                expiry,
            });
        }
        for m in raw.void_storms {
            let (Some(tier), Some(expiry)) = (Tier::parse(&m.tier), m.expiry.and_then(|d| d.ms()))
            else {
                continue;
            };
            let info = names.nodes.get(&m.node);
            let place = info.map_or_else(
                || Place { node: m.node, planet: String::new() },
                |i| i.place.clone(),
            );
            fissures.push(Fissure {
                tier,
                kind: FissureKind::Storm,
                mission: info
                    .map(|i| i.mission.clone())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "Railjack".into()),
                place,
                faction: info.map(|i| i.faction.clone()).unwrap_or_default(),
                levels: info.and_then(|i| i.levels),
                expiry,
            });
        }
        fissures.sort_by_key(|f| (f.tier, f.expiry));

        let sortie = raw.sorties.into_iter().next().map(|s| Sortie {
            boss: boss_name(&s.boss),
            missions: s
                .variants
                .into_iter()
                .map(|m| SortieMission {
                    mission: names.mission(&m.mission_type),
                    place: names.place(&m.node),
                    modifier: Some(modifier_name(&m.modifier_type)),
                })
                .collect(),
            expiry: s.expiry.and_then(|d| d.ms()).unwrap_or(0),
        });
        let archon = raw.lite_sorties.into_iter().next().map(|s| Sortie {
            boss: boss_name(&s.boss),
            missions: s
                .missions
                .into_iter()
                .map(|m| SortieMission {
                    mission: names.mission(&m.mission_type),
                    place: names.place(&m.node),
                    modifier: None,
                })
                .collect(),
            expiry: s.expiry.and_then(|d| d.ms()).unwrap_or(0),
        });
        let trader = raw.void_traders.into_iter().next().map(|t| Trader {
            place: names.place(&t.node),
            activation: t.activation.and_then(|d| d.ms()).unwrap_or(0),
            expiry: t.expiry.and_then(|d| d.ms()).unwrap_or(0),
            items: t
                .manifest
                .into_iter()
                .map(|i| TraderItem {
                    path: i.item_type.replacen("/StoreItems", "", 1),
                    ducats: i.prime_price,
                    credits: i.regular_price,
                })
                .collect(),
        });

        let invasions = raw
            .invasions
            .into_iter()
            .filter(|i| !i.completed)
            .map(|i| {
                let goal = if i.goal > 0.0 { i.goal } else { 1.0 };
                // The count runs from -goal, a defender win, to goal, an
                // attacker win. Infested attackers start at 0 and only go down.
                let share = if i.faction == "FC_INFESTATION" {
                    1.0 + i.count / goal
                } else {
                    (1.0 + i.count / goal) / 2.0
                };
                Invasion {
                    place: names.place(&i.node),
                    attacker: names.faction(&i.faction),
                    defender: names.faction(&i.defender_faction),
                    attacker_reward: raw_rewards(i.attacker_reward),
                    defender_reward: raw_rewards(i.defender_reward),
                    attacker_share: share.clamp(0.0, 1.0) as f32,
                }
            })
            .collect();

        let cetus_end = raw
            .syndicate_missions
            .into_iter()
            .find(|s| s.tag == "CetusSyndicate")
            .and_then(|s| s.expiry.and_then(|d| d.ms()));

        Self {
            fissures,
            sortie,
            archon,
            trader,
            invasions,
            cetus_end,
        }
    }

    /// Day and night on the open worlds at `now`.
    pub fn cycles(&self, now: i64) -> Vec<Cycle> {
        const MIN: i64 = 60_000;
        let mut out = Vec::with_capacity(3);
        // A Cetus day lasts 100 minutes and its night 50. The night ends when
        // the bounties do. Cambion Drift follows the same clock.
        if let Some(mut end) = self.cetus_end {
            const CYCLE: i64 = 150 * MIN;
            if end <= now {
                end += ((now - end) / CYCLE + 1) * CYCLE;
            }
            let night = end - now <= 50 * MIN;
            let ends = if night { end } else { end - 50 * MIN };
            out.push(Cycle {
                place: "Plains of Eidolon",
                state: if night { "Night" } else { "Day" },
                ends,
            });
            out.push(Cycle {
                place: "Cambion Drift",
                state: if night { "Vome" } else { "Fass" },
                ends,
            });
        }
        // Orb Vallis runs a fixed 1600 second loop: 400 warm, 1200 cold,
        // counted from a warm start.
        const VALLIS_EPOCH: i64 = 1_541_837_628_000;
        let (lap, warm) = (1_600_000, 400_000);
        let into = (now - VALLIS_EPOCH).rem_euclid(lap);
        let (state, ends) = if into < warm {
            ("Warm", now - into + warm)
        } else {
            ("Cold", now - into + lap)
        };
        out.push(Cycle { place: "Orb Vallis", state, ends });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        let mut nodes = AHashMap::new();
        nodes.insert(
            "SolNode122".into(),
            NodeInfo {
                place: Place {
                    node: "Stephano".into(),
                    planet: "Uranus".into(),
                },
                mission: "Defense".into(),
                faction: "Grineer".into(),
                levels: Some((24, 29)),
            },
        );
        Names {
            nodes,
            missions: [("MT_DEFENSE".to_owned(), "Defense".to_owned())].into(),
            factions: [("FC_GRINEER".to_owned(), "Grineer".to_owned())].into(),
        }
    }

    #[test]
    fn parses_fissures_and_invasions() {
        let v = serde_json::json!({
            "ActiveMissions": [
                {"Node": "SolNode122", "MissionType": "MT_DEFENSE", "Modifier": "VoidT3", "Hard": true,
                 "Expiry": {"$date": {"$numberLong": "2000"}}},
                {"Node": "TauNode155", "MissionType": "MT_CONVOY_DEFENSE", "Modifier": "VoidT6",
                 "Expiry": {"$date": {"$numberLong": "1000"}}}
            ],
            "Invasions": [
                {"Faction": "FC_INFESTATION", "DefenderFaction": "FC_GRINEER", "Node": "SolNode122",
                 "Count": -7500, "Goal": 30000, "Completed": false,
                 "AttackerReward": [], "DefenderReward": {"countedItems": [{"ItemType": "/A/B", "ItemCount": 3}]}},
                {"Faction": "FC_CORPUS", "DefenderFaction": "FC_GRINEER", "Node": "SolNode122",
                 "Count": 10, "Goal": 10, "Completed": true}
            ]
        });
        let bytes = serde_json::to_vec(&v).unwrap();
        let w = World::parse_bytes(&bytes, &names()).unwrap();
        assert_eq!(w.fissures.len(), 2);
        let neo = &w.fissures[0];
        assert_eq!(neo.tier, Tier::Neo);
        assert_eq!(neo.kind, FissureKind::SteelPath);
        assert_eq!(neo.place.node, "Stephano");
        assert_eq!(neo.levels, Some((124, 129)));
        let omnia = &w.fissures[1];
        assert_eq!(omnia.mission, "Convoy Defense");
        assert_eq!(omnia.place.node, "TauNode155");
        assert_eq!(w.invasions.len(), 1);
        assert_eq!(w.invasions[0].attacker_share, 0.75);
        assert_eq!(w.invasions[0].defender_reward, vec![("/A/B".to_owned(), 3)]);
        assert!(w.invasions[0].attacker_reward.is_empty());
    }

    #[test]
    fn cycles_follow_the_bounty_clock() {
        let min = 60_000;
        let w = World {
            fissures: Vec::new(),
            sortie: None,
            archon: None,
            trader: None,
            invasions: Vec::new(),
            cetus_end: Some(1_000 * min),
        };
        let c = w.cycles(1_000 * min - 30 * min);
        assert_eq!((c[0].state, c[0].ends), ("Night", 1_000 * min));
        let c = w.cycles(1_000 * min - 120 * min);
        assert_eq!((c[0].state, c[0].ends), ("Day", 950 * min));
        // After the stored end the clock keeps going in 150 minute steps.
        let c = w.cycles(1_000 * min + 10 * min);
        assert_eq!((c[0].state, c[0].ends), ("Day", 1_100 * min));
    }

    #[test]
    #[ignore = "needs network"]
    fn live_world_state() {
        let names = Names::load(false).unwrap();
        let w = World::fetch(&names).unwrap();
        assert!(!w.fissures.is_empty());
        for f in &w.fissures {
            println!("{:?} {:?} {} | {} {} | {} {:?}", f.tier, f.kind, f.mission, f.place.node, f.place.planet, f.faction, f.levels);
        }
        for s in w.sortie.iter().chain(&w.archon) {
            println!("{}", s.boss);
            for m in &s.missions {
                println!("  {} {} {} {:?}", m.mission, m.place.node, m.place.planet, m.modifier);
            }
        }
        if let Some(t) = &w.trader {
            println!("baro {} {} items", t.place.node, t.items.len());
        }
        for i in &w.invasions {
            println!("{} {} vs {} {:.2} {:?} {:?}", i.place.node, i.attacker, i.defender, i.attacker_share, i.attacker_reward, i.defender_reward);
        }
        for c in w.cycles(now_ms()) {
            println!("{} {} {}", c.place, c.state, (c.ends - now_ms()) / 60_000);
        }
    }

    #[test]
    fn tidies_capitals() {
        assert_eq!(tidy("MOBILE DEFENSE"), "Mobile Defense");
        assert_eq!(tidy("Mirror Defense"), "Mirror Defense");
        assert_eq!(pretty_code("MT_VOID_CASCADE"), "Void Cascade");
    }
}
