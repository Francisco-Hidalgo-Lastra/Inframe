//! The live world state from Warframe's servers: void fissures, sorties,
//! Baro Ki'Teer, invasions and the open world cycles. Node, mission and
//! faction names come from the public export.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::catalog::{self, DICT};

const WORLD_STATE_URL: &str = "https://api.warframe.com/cdn/worldState.php";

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
    nodes: HashMap<String, NodeInfo>,
    missions: HashMap<String, String>,
    factions: HashMap<String, String>,
}

/// The export writes some names in capitals ("MOBILE DEFENSE"). Those get
/// title case; names with lower case letters stay as they are.
fn tidy(s: &str) -> String {
    if s.chars().any(|c| c.is_lowercase()) {
        return s.to_owned();
    }
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_string() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "MT_MOBILE_DEFENSE" becomes "Mobile Defense", for codes the export lacks.
fn pretty_code(code: &str) -> String {
    let rest = code.split_once('_').map_or(code, |(_, r)| r);
    tidy(&rest.replace('_', " "))
}

impl Names {
    pub fn load(refresh: bool) -> Result<Self> {
        let dict = catalog::load_file(DICT, refresh)?;
        let tr = |v: &Value| -> Option<String> {
            dict.get(v.as_str()?)
                .and_then(Value::as_str)
                .map(|s| tidy(&catalog::strip_tags(s)))
        };
        let mut missions = HashMap::new();
        for (code, v) in catalog::load_file("ExportMissionTypes", refresh)? {
            if let Some(name) = tr(&v["name"]) {
                missions.insert(code, name);
            }
        }
        let mut factions = HashMap::new();
        for (code, v) in catalog::load_file("ExportFactions", refresh)? {
            if let Some(name) = tr(&v["name"]) {
                factions.insert(code, name);
            }
        }
        let mut nodes = HashMap::new();
        for (id, v) in catalog::load_file("ExportRegions", refresh)? {
            let level = |k: &str| v[k].as_u64().map(|l| l as u32);
            let info = NodeInfo {
                place: Place {
                    node: tr(&v["name"]).unwrap_or_else(|| id.clone()),
                    planet: tr(&v["systemName"]).unwrap_or_default(),
                },
                mission: tr(&v["missionName"]).unwrap_or_default(),
                faction: v["faction"]
                    .as_str()
                    .and_then(|f| factions.get(f).cloned())
                    .unwrap_or_default(),
                levels: level("minEnemyLevel").zip(level("maxEnemyLevel")),
            };
            nodes.insert(id, info);
        }
        Ok(Self { nodes, missions, factions })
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

/// Reads `{"$date": {"$numberLong": "..."}}`.
fn date(v: &Value) -> Option<i64> {
    v["$date"]["$numberLong"].as_str()?.parse().ok()
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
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

fn rewards(v: &Value) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = v["countedItems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| (str_of(i, "ItemType").to_owned(), i["ItemCount"].as_u64().unwrap_or(1)))
        .collect();
    out.extend(
        v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|p| (p.to_owned(), 1)),
    );
    out
}

impl World {
    /// Downloads the world state.
    pub fn fetch(names: &Names) -> Result<Self> {
        let bytes = catalog::fetch(WORLD_STATE_URL)?;
        let v: Value = serde_json::from_slice(&bytes).context("world state is not valid JSON")?;
        Ok(Self::parse(&v, names))
    }

    pub fn parse(v: &Value, names: &Names) -> Self {
        let list = |key: &str| v[key].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let mut fissures = Vec::new();
        for m in list("ActiveMissions") {
            let (Some(tier), Some(expiry)) = (Tier::parse(str_of(m, "Modifier")), date(&m["Expiry"]))
            else {
                continue;
            };
            let node = str_of(m, "Node");
            let info = names.nodes.get(node);
            let hard = m["Hard"].as_bool().unwrap_or(false);
            fissures.push(Fissure {
                tier,
                kind: if hard { FissureKind::SteelPath } else { FissureKind::Normal },
                mission: names.mission(str_of(m, "MissionType")),
                place: names.place(node),
                faction: info.map(|i| i.faction.clone()).unwrap_or_default(),
                levels: info
                    .and_then(|i| i.levels)
                    .map(|(lo, hi)| if hard { (lo + 100, hi + 100) } else { (lo, hi) }),
                expiry,
            });
        }
        for m in list("VoidStorms") {
            let (Some(tier), Some(expiry)) =
                (Tier::parse(str_of(m, "ActiveMissionTier")), date(&m["Expiry"]))
            else {
                continue;
            };
            let node = str_of(m, "Node");
            let info = names.nodes.get(node);
            fissures.push(Fissure {
                tier,
                kind: FissureKind::Storm,
                mission: info
                    .map(|i| i.mission.clone())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "Railjack".into()),
                place: names.place(node),
                faction: info.map(|i| i.faction.clone()).unwrap_or_default(),
                levels: info.and_then(|i| i.levels),
                expiry,
            });
        }
        fissures.sort_by_key(|f| (f.tier, f.expiry));

        let sortie = list("Sorties").first().map(|s| Sortie {
            boss: boss_name(str_of(s, "Boss")),
            missions: s["Variants"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| SortieMission {
                    mission: names.mission(str_of(m, "missionType")),
                    place: names.place(str_of(m, "node")),
                    modifier: Some(modifier_name(str_of(m, "modifierType"))),
                })
                .collect(),
            expiry: date(&s["Expiry"]).unwrap_or(0),
        });
        let archon = list("LiteSorties").first().map(|s| Sortie {
            boss: boss_name(str_of(s, "Boss")),
            missions: s["Missions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| SortieMission {
                    mission: names.mission(str_of(m, "missionType")),
                    place: names.place(str_of(m, "node")),
                    modifier: None,
                })
                .collect(),
            expiry: date(&s["Expiry"]).unwrap_or(0),
        });
        let trader = list("VoidTraders").first().map(|t| Trader {
            place: names.place(str_of(t, "Node")),
            activation: date(&t["Activation"]).unwrap_or(0),
            expiry: date(&t["Expiry"]).unwrap_or(0),
            items: t["Manifest"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| TraderItem {
                    path: str_of(i, "ItemType").replacen("/StoreItems", "", 1),
                    ducats: i["PrimePrice"].as_u64().unwrap_or(0),
                    credits: i["RegularPrice"].as_u64().unwrap_or(0),
                })
                .collect(),
        });

        let invasions = list("Invasions")
            .iter()
            .filter(|i| !i["Completed"].as_bool().unwrap_or(false))
            .map(|i| {
                let attacker = str_of(i, "Faction");
                let count = i["Count"].as_f64().unwrap_or(0.0);
                let goal = i["Goal"].as_f64().filter(|g| *g > 0.0).unwrap_or(1.0);
                // The count runs from -goal, a defender win, to goal, an
                // attacker win. Infested attackers start at 0 and only go down.
                let share = if attacker == "FC_INFESTATION" {
                    1.0 + count / goal
                } else {
                    (1.0 + count / goal) / 2.0
                };
                Invasion {
                    place: names.place(str_of(i, "Node")),
                    attacker: names.faction(attacker),
                    defender: names.faction(str_of(i, "DefenderFaction")),
                    attacker_reward: rewards(&i["AttackerReward"]),
                    defender_reward: rewards(&i["DefenderReward"]),
                    attacker_share: share.clamp(0.0, 1.0) as f32,
                }
            })
            .collect();

        let cetus_end = list("SyndicateMissions")
            .iter()
            .find(|s| str_of(s, "Tag") == "CetusSyndicate")
            .and_then(|s| date(&s["Expiry"]));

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
        let mut out = Vec::new();
        // A Cetus day lasts 100 minutes and its night 50. The night ends when
        // the bounties do. Cambion Drift follows the same clock.
        if let Some(mut end) = self.cetus_end {
            while end <= now {
                end += 150 * MIN;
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
        let mut nodes = HashMap::new();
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
        let w = World::parse(&v, &names());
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
