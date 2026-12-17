//! Weapon stats from ExportWeapons, with Incarnon and rank 40 flags.

use ahash::AHashSet;
use serde::Deserialize;
use serde::de::IgnoredAny;
#[cfg(test)]
use serde_json::Value;

use crate::bincache;

/// Damage types in the order of the `damagePerShot` array
/// (wiki.warframe.com/w/Public_Export). Slots 15 to 18 are drain types that
/// no player weapon uses.
pub const DAMAGE_TYPES: [&str; 20] = [
    "Impact",
    "Puncture",
    "Slash",
    "Heat",
    "Cold",
    "Electricity",
    "Toxin",
    "Blast",
    "Radiation",
    "Gas",
    "Magnetic",
    "Viral",
    "Corrosive",
    "Void",
    "Tau",
    "Cinematic",
    "Shield drain",
    "Health drain",
    "Energy drain",
    "True",
];

/// Weapons with an Incarnon form of their own. The export doesn't mark them.
const NATIVE_INCARNON: &[&str] = &[
    "Felarx", "Innodem", "Laetum", "Phenmor", "Praedos", "Onos", "Ruvox", "Thalys",
];

/// Prefixes and suffixes of the variants that take their base weapon's Genesis.
const VARIANT_PREFIXES: &[&str] = &["Prisma ", "MK1-", "Dex ", "Telos ", "Synoid ", "Sancti ", "Rakta "];
const VARIANT_SUFFIXES: &[&str] = &[" Prime", " Wraith", " Vandal"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incarnon {
    /// Built in, like the Zariman weapons.
    Native,
    /// Unlocked with an Incarnon Genesis adapter.
    Genesis,
}

impl Incarnon {
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Built in",
            Self::Genesis => "Genesis",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Weapon {
    pub path: String,
    pub name: String,
    /// "Primary", "Secondary", "Melee", ...
    pub kind: &'static str,
    /// Base damage per shot, or per hit for melee.
    pub damage: f64,
    /// Nonzero damage by type, as indices into `DAMAGE_TYPES`.
    pub breakdown: Vec<(usize, f64)>,
    /// Shots per second, or attack speed for melee.
    pub fire_rate: Option<f64>,
    pub crit_chance: Option<f64>,
    pub crit_mult: Option<f64>,
    pub status: Option<f64>,
    pub multishot: Option<f64>,
    pub magazine: Option<u64>,
    pub reload: Option<f64>,
    pub mastery: Option<u64>,
    pub max_rank: u64,
    pub incarnon: Option<Incarnon>,
    pub heavy_attack: Option<f64>,
    pub slam: Option<f64>,
    pub slide: Option<f64>,
    pub range: Option<f64>,
    pub accuracy: Option<f64>,
    pub trigger: Option<String>,
    pub noise: Option<String>,
    pub tradable: bool,
    /// Game path of the store icon, such as "/Lotus/Interface/Icons/....png".
    pub icon: Option<String>,
    akimbo: bool,
}

fn kind(category: &str) -> Option<&'static str> {
    Some(match category {
        "LongGuns" => "Primary",
        "Pistols" => "Secondary",
        "Melee" => "Melee",
        "SpaceGuns" => "Arch-guns",
        "SpaceMelee" => "Arch-melee",
        "SentinelWeapons" => "Companion weapons",
        "SpecialItems" => "Exalted",
        "OperatorAmps" => "Amps",
        "DrifterMelee" => "Drifter melee",
        _ => return None,
    })
}

impl Weapon {
    /// Expected damage per second while firing, before mods: damage per shot
    /// times multishot times fire rate, scaled by the average crit bonus.
    /// Crit chance above 100% gives higher crit tiers, and the average still
    /// grows linearly with it.
    pub fn burst_dps(&self) -> Option<f64> {
        let rate = self.fire_rate.filter(|&r| r > 0.0)?;
        let crit = 1.0 + self.crit_chance.unwrap_or(0.0) * (self.crit_mult.unwrap_or(1.0) - 1.0);
        Some(self.damage * self.multishot.unwrap_or(1.0) * rate * crit)
    }

    /// Burst DPS averaged over emptying the magazine and reloading it. Each
    /// shot takes one round whatever the multishot. Weapons without a
    /// magazine or a reload time, like melee, keep their burst DPS. It
    /// ignores status effects.
    pub fn dps(&self) -> Option<f64> {
        let burst = self.burst_dps()?;
        let (Some(mag), Some(reload), Some(rate)) = (self.magazine, self.reload, self.fire_rate) else {
            return Some(burst);
        };
        if mag == 0 || reload <= 0.0 {
            return Some(burst);
        }
        let firing = mag as f64 / rate;
        Some(burst * firing / (firing + reload))
    }
}

fn kind_to_u8(k: &'static str) -> u8 {
    match k {
        "Primary" => 0,
        "Secondary" => 1,
        "Melee" => 2,
        "Arch-guns" => 3,
        "Arch-melee" => 4,
        "Companion weapons" => 5,
        "Exalted" => 6,
        "Amps" => 7,
        "Drifter melee" => 8,
        _ => 255,
    }
}

fn kind_from_u8(b: u8) -> Option<&'static str> {
    Some(match b {
        0 => "Primary",
        1 => "Secondary",
        2 => "Melee",
        3 => "Arch-guns",
        4 => "Arch-melee",
        5 => "Companion weapons",
        6 => "Exalted",
        7 => "Amps",
        8 => "Drifter melee",
        _ => return None,
    })
}

/// Minimal typed representation of an `ExportWeapons` entry, skipping `behaviours`
/// and other unused fields without allocating.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawWeapon {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub product_category: Option<String>,
    #[serde(default)]
    pub prime_selling_price: Option<u64>,
    #[serde(default)]
    pub behaviours: Option<IgnoredAny>,
    #[serde(default)]
    pub part_type: Option<IgnoredAny>,
    #[serde(default)]
    pub damage_per_shot: Option<Vec<f64>>,
    #[serde(default)]
    pub total_damage: Option<f64>,
    #[serde(default)]
    pub fire_rate: Option<f64>,
    #[serde(default)]
    pub critical_chance: Option<f64>,
    #[serde(default)]
    pub critical_multiplier: Option<f64>,
    #[serde(default)]
    pub proc_chance: Option<f64>,
    #[serde(default)]
    pub multishot: Option<f64>,
    #[serde(default)]
    pub magazine_size: Option<u64>,
    #[serde(default)]
    pub reload_time: Option<f64>,
    #[serde(default)]
    pub mastery_req: Option<u64>,
    #[serde(default)]
    pub max_level_cap: Option<u64>,
    #[serde(default)]
    pub heavy_attack_damage: Option<f64>,
    #[serde(default)]
    pub slam_attack: Option<f64>,
    #[serde(default)]
    pub slide_attack: Option<f64>,
    #[serde(default)]
    pub range: Option<f64>,
    #[serde(default)]
    pub accuracy: Option<f64>,
    #[serde(default)]
    pub trigger: Option<String>,
    #[serde(default)]
    pub noise: Option<String>,
    #[serde(default)]
    pub tradable: bool,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub parent_name: Option<String>,
}

/// Reads one typed `ExportWeapons` entry. Modular parts (Zaw strikes, Kitgun
/// chambers) have no `behaviours` and are skipped.
pub fn parse_raw(path: &str, v: &RawWeapon, name: String) -> Option<Weapon> {
    if v.behaviours.is_none() || v.part_type.is_some() || name.is_empty() {
        return None;
    }
    let kind = kind(v.product_category.as_deref()?)?;
    let breakdown: Vec<(usize, f64)> = v
        .damage_per_shot
        .as_deref()
        .map(|a| {
            a.iter()
                .enumerate()
                .take(DAMAGE_TYPES.len())
                .filter_map(|(i, &x)| (x > 0.0).then_some((i, x)))
                .collect()
        })
        .unwrap_or_default();
    let damage = v
        .total_damage
        .unwrap_or_else(|| breakdown.iter().map(|(_, x)| x).sum());
    let parent = v.parent_name.as_deref().unwrap_or("");
    Some(Weapon {
        path: path.to_owned(),
        kind,
        damage,
        breakdown,
        fire_rate: v.fire_rate,
        crit_chance: v.critical_chance,
        crit_mult: v.critical_multiplier,
        status: v.proc_chance,
        multishot: v.multishot,
        magazine: v.magazine_size,
        reload: v.reload_time,
        mastery: v.mastery_req,
        max_rank: v.max_level_cap.unwrap_or(30),
        incarnon: NATIVE_INCARNON
            .contains(&name.as_str())
            .then_some(Incarnon::Native),
        heavy_attack: v.heavy_attack_damage,
        slam: v.slam_attack,
        slide: v.slide_attack,
        range: v.range,
        accuracy: v.accuracy,
        trigger: v.trigger.clone(),
        noise: v.noise.clone(),
        tradable: v.tradable,
        icon: v.icon.clone(),
        akimbo: path.contains("/Akimbo/") || parent.contains("/Akimbo/"),
        name,
    })
}

impl Weapon {
    pub(crate) fn write_bin(&self, w: &mut bincache::Writer) {
        w.str(&self.path);
        w.str(&self.name);
        w.u8(kind_to_u8(self.kind));
        w.f64(self.damage);
        w.len(self.breakdown.len());
        for &(i, x) in &self.breakdown {
            w.u8(i as u8);
            w.f64(x);
        }
        w.opt_f64(self.fire_rate);
        w.opt_f64(self.crit_chance);
        w.opt_f64(self.crit_mult);
        w.opt_f64(self.status);
        w.opt_f64(self.multishot);
        w.opt_u64(self.magazine);
        w.opt_f64(self.reload);
        w.opt_u64(self.mastery);
        w.u64(self.max_rank);
        w.u8(match self.incarnon {
            None => 0,
            Some(Incarnon::Native) => 1,
            Some(Incarnon::Genesis) => 2,
        });
        w.opt_f64(self.heavy_attack);
        w.opt_f64(self.slam);
        w.opt_f64(self.slide);
        w.opt_f64(self.range);
        w.opt_f64(self.accuracy);
        w.opt_str(self.trigger.as_deref());
        w.opt_str(self.noise.as_deref());
        w.bool(self.tradable);
        w.opt_str(self.icon.as_deref());
        w.bool(self.akimbo);
    }

    pub(crate) fn read_bin(r: &mut bincache::Reader<'_>) -> Option<Self> {
        let path = r.string()?;
        let name = r.string()?;
        let kind = kind_from_u8(r.u8()?)?;
        let damage = r.f64()?;
        let blen = r.len()?;
        let mut breakdown = Vec::with_capacity(blen);
        for _ in 0..blen {
            let i = r.u8()? as usize;
            let x = r.f64()?;
            breakdown.push((i, x));
        }
        let fire_rate = r.opt_f64()?;
        let crit_chance = r.opt_f64()?;
        let crit_mult = r.opt_f64()?;
        let status = r.opt_f64()?;
        let multishot = r.opt_f64()?;
        let magazine = r.opt_u64()?;
        let reload = r.opt_f64()?;
        let mastery = r.opt_u64()?;
        let max_rank = r.u64()?;
        let incarnon = match r.u8()? {
            0 => None,
            1 => Some(Incarnon::Native),
            2 => Some(Incarnon::Genesis),
            _ => return None,
        };
        let heavy_attack = r.opt_f64()?;
        let slam = r.opt_f64()?;
        let slide = r.opt_f64()?;
        let range = r.opt_f64()?;
        let accuracy = r.opt_f64()?;
        let trigger = r.opt_string()?;
        let noise = r.opt_string()?;
        let tradable = r.bool()?;
        let icon = r.opt_string()?;
        let akimbo = r.bool()?;
        Some(Self {
            path,
            name,
            kind,
            damage,
            breakdown,
            fire_rate,
            crit_chance,
            crit_mult,
            status,
            multishot,
            magazine,
            reload,
            mastery,
            max_rank,
            incarnon,
            heavy_attack,
            slam,
            slide,
            range,
            accuracy,
            trigger,
            noise,
            tradable,
            icon,
            akimbo,
        })
    }
}

/// Reads one ExportWeapons entry. Modular parts (Zaw strikes, Kitgun chambers)
/// have no `behaviours` and are skipped.
#[cfg(test)]
pub fn parse(path: &str, v: &Value, name: String) -> Option<Weapon> {
    if v.get("behaviours").is_none() || v.get("partType").is_some() || name.is_empty() {
        return None;
    }
    let kind = kind(v["productCategory"].as_str()?)?;
    let f = |key: &str| v[key].as_f64();
    let breakdown = v["damagePerShot"]
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, x)| x.as_f64().filter(|&x| x > 0.0).map(|x| (i, x)))
                .filter(|&(i, _)| i < DAMAGE_TYPES.len())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let damage = f("totalDamage").unwrap_or_else(|| breakdown.iter().map(|(_, x)| x).sum());
    let parent = v["parentName"].as_str().unwrap_or("");
    Some(Weapon {
        path: path.to_owned(),
        kind,
        damage,
        breakdown,
        fire_rate: f("fireRate"),
        crit_chance: f("criticalChance"),
        crit_mult: f("criticalMultiplier"),
        status: f("procChance"),
        multishot: f("multishot"),
        magazine: v["magazineSize"].as_u64(),
        reload: f("reloadTime"),
        mastery: v["masteryReq"].as_u64(),
        max_rank: v["maxLevelCap"].as_u64().unwrap_or(30),
        incarnon: NATIVE_INCARNON
            .contains(&name.as_str())
            .then_some(Incarnon::Native),
        heavy_attack: f("heavyAttackDamage"),
        slam: f("slamAttack"),
        slide: f("slideAttack"),
        range: f("range"),
        accuracy: f("accuracy"),
        trigger: v["trigger"].as_str().map(str::to_owned),
        noise: v["noise"].as_str().map(str::to_owned),
        tradable: v["tradable"].as_bool().unwrap_or(false),
        icon: v["icon"].as_str().map(str::to_owned),
        akimbo: path.contains("/Akimbo/") || parent.contains("/Akimbo/"),
        name,
    })
}

/// The weapon a variant is based on: "MK1-Braton" and "Braton Prime" give "Braton".
fn base_name(name: &str) -> &str {
    let mut n = name;
    for p in VARIANT_PREFIXES {
        n = n.strip_prefix(p).unwrap_or(n);
    }
    for s in VARIANT_SUFFIXES {
        n = n.strip_suffix(s).unwrap_or(n);
    }
    n
}

/// Marks the weapons an Incarnon Genesis fits. `genesis` holds the adapter
/// names, such as "Braton Incarnon Genesis". Every variant of the base weapon
/// takes it, except akimbo pistols, which count as a separate weapon.
pub fn mark_genesis(weapons: &mut [Weapon], genesis: &[String]) {
    let bases: AHashSet<&str> = genesis
        .iter()
        .filter_map(|g| g.strip_suffix(" Incarnon Genesis"))
        .collect();
    for w in weapons {
        let gun_or_melee = matches!(w.kind, "Primary" | "Secondary" | "Melee");
        if w.incarnon.is_none() && gun_or_melee && !w.akimbo && bases.contains(base_name(&w.name)) {
            w.incarnon = Some(Incarnon::Genesis);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn weapon(path: &str, name: &str, parent: &str) -> Weapon {
        let v = json!({
            "behaviours": [],
            "productCategory": "Pistols",
            "parentName": parent,
            "damagePerShot": [10, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            "totalDamage": 30,
        });
        parse(path, &v, name.into()).unwrap()
    }

    #[test]
    fn genesis_fits_variants_but_not_akimbo() {
        let mut ws = vec![
            weapon("/W/Furis", "Furis", "/Lotus/Weapons/Tenno/Pistol/X"),
            weapon("/W/MK1Furis", "MK1-Furis", "/Lotus/Weapons/Tenno/Pistol/X"),
            weapon("/W/DexFuris", "Dex Furis", "/Lotus/Weapons/Tenno/Akimbo/AkimboAutoPistols"),
            weapon("/W/LatoV", "Lato Vandal", "/X"),
            weapon("/W/KuvaLato", "Kuva Lato", "/X"),
            weapon("/W/Laetum", "Laetum", "/X"),
        ];
        mark_genesis(&mut ws, &["Furis Incarnon Genesis".into(), "Lato Incarnon Genesis".into()]);
        let got: Vec<_> = ws.iter().map(|w| w.incarnon).collect();
        use Incarnon::*;
        assert_eq!(got, [Some(Genesis), Some(Genesis), None, Some(Genesis), None, Some(Native)]);
    }

    #[test]
    #[ignore = "needs item data"]
    fn exported_weapons() {
        let cat = crate::catalog::Catalog::load(false).unwrap();
        let ws = cat.weapons();
        let get = |n: &str| ws.iter().find(|w| w.name == n).unwrap_or_else(|| panic!("{n}"));
        use Incarnon::*;
        assert_eq!(get("Braton Vandal").incarnon, Some(Genesis));
        assert_eq!(get("Dex Furis").incarnon, None);
        assert_eq!(get("Laetum").incarnon, Some(Native));
        assert_eq!(get("Kuva Bramma").max_rank, 40);
        assert_eq!(get("Lato").breakdown, [(0, 10.0), (1, 10.0), (2, 20.0)]);
        let genesis = ws.iter().filter(|w| w.incarnon == Some(Genesis)).count();
        let natives = ws.iter().filter(|w| w.incarnon == Some(Native)).count();
        let r40 = ws.iter().filter(|w| w.max_rank >= 40).count();
        println!("weapons {}, genesis {genesis}, native {natives}, rank 40 {r40}", ws.len());
        assert_eq!(natives, NATIVE_INCARNON.len());
    }

    #[test]
    fn dps_counts_multishot_and_average_crit() {
        let mut w = weapon("/W/Lato", "Lato", "/X");
        assert_eq!(w.dps(), None);
        w.fire_rate = Some(2.0);
        w.multishot = Some(3.0);
        w.crit_chance = Some(0.5);
        w.crit_mult = Some(3.0);
        // 30 damage, 3 pellets, 2 shots a second, crits add 50% of 2x on average.
        assert_eq!(w.burst_dps(), Some(360.0));
        // No magazine or reload: nothing to average over.
        assert_eq!(w.dps(), Some(360.0));
    }

    #[test]
    fn dps_spreads_damage_over_the_reload() {
        let mut w = weapon("/W/Lato", "Lato", "/X");
        w.fire_rate = Some(2.0);
        w.multishot = Some(3.0);
        w.magazine = Some(6);
        w.reload = Some(1.0);
        // 3 s to empty 6 rounds, then 1 s to reload: firing 3/4 of the time.
        assert_eq!(w.burst_dps(), Some(180.0));
        assert_eq!(w.dps(), Some(135.0));
        w.reload = Some(0.0);
        assert_eq!(w.dps(), Some(180.0));
    }

    #[test]
    fn breakdown_keeps_nonzero_types() {
        let w = weapon("/W/Lato", "Lato", "/X");
        assert_eq!(w.breakdown, [(0, 10.0), (2, 20.0)]);
        assert_eq!(w.damage, 30.0);
        assert_eq!(w.max_rank, 30);
    }
}
