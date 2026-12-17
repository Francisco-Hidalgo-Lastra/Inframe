//! What syndicate and vendor shops sell, and what each offer costs, from
//! DE's public export.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;

use ahash::{AHashMap, AHashSet};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};

use crate::bincache;
use crate::catalog::{self, DICT};

const TRADERS_MAGIC: &[u8; 4] = b"IFTR";
const TRADERS_VERSION: u32 = 1;

/// What one offer costs.
#[derive(Clone, Debug, PartialEq)]
pub enum Cost {
    Standing(u64),
    /// Items such as animal tags or Steel Essence, as (game path, count).
    Items(Vec<(String, u64)>),
    Ducats {
        ducats: u64,
        credits: u64,
    },
    /// The shop picks the price at random each rotation.
    Varies,
}

impl Cost {
    /// The units the value column divides by: standing, ducats, or the items
    /// counted together.
    pub fn units(&self) -> Option<u64> {
        match self {
            Self::Standing(n) => Some(*n),
            Self::Items(items) => Some(items.iter().map(|(_, n)| n).sum()),
            Self::Ducats { ducats, .. } => Some(*ducats),
            Self::Varies => None,
        }
        .filter(|&n| n > 0)
    }
}

#[derive(Clone, Debug)]
pub struct Offer {
    /// Game path of the item, without "/StoreItems".
    pub path: String,
    pub cost: Cost,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShopKind {
    Syndicate,
    Vendor,
}

#[derive(Clone, Debug)]
pub struct Shop {
    pub name: String,
    /// One of `PLACES`.
    pub place: &'static str,
    pub kind: ShopKind,
    /// The stock changes over time; the offers are everything it can sell.
    pub rotates: bool,
    pub offers: Vec<Offer>,
}

/// Where shops are, in star chart order. The Traders list shows one
/// section per place.
pub const PLACES: &[&str] = &[
    "Earth",
    "Venus",
    "Deimos",
    "Zariman",
    "Höllvania",
    "Duviri",
    "Drifter's Camp",
    "Relays",
];

/// Syndicates whose shops are always open, and where. Event, Nightwave and
/// empty syndicates are left out, and so are the six relay syndicates.
const SYNDICATES: &[(&str, &str)] = &[
    ("CetusSyndicate", "Earth"),
    ("QuillsSyndicate", "Earth"),
    ("SolarisSyndicate", "Venus"),
    ("VoxSyndicate", "Venus"),
    ("VentKidsSyndicate", "Venus"),
    ("EntratiSyndicate", "Deimos"),
    ("NecraloidSyndicate", "Deimos"),
    ("EntratiLabSyndicate", "Deimos"),
    ("ZarimanSyndicate", "Zariman"),
    ("HexSyndicate", "Höllvania"),
    ("ConclaveSyndicate", "Relays"),
    ("LibrarySyndicate", "Relays"),
];

/// Vendor manifests, the name of the person who sells them, and where.
const VENDORS: &[(&str, &str, &str)] = &[
    (
        "Ostron/ConservationRewardsManifest",
        "Master Teasonai",
        "Earth",
    ),
    (
        "Solaris/ConservationRewardsManifest",
        "The Business",
        "Venus",
    ),
    ("Solaris/NightcapVendorManifest", "Nightcap", "Venus"),
    ("Deimos/ConservationRewardsManifest", "Son", "Deimos"),
    ("Deimos/OtakLastWishManifest", "Otak", "Deimos"),
    (
        "Zariman/ArchimedeanVoidEclipseManifest",
        "Void Eclipse",
        "Zariman",
    ),
    ("Duviri/AcrithisVendorManifest", "Acrithis", "Duviri"),
    (
        "Duviri/AcrithisKullervoShopManifest",
        "Acrithis, Kullervo's Hold",
        "Duviri",
    ),
    ("Kahl/ChipperVendorManifest", "Chipper", "Drifter's Camp"),
    (
        "Hubs/TeshinHardModeVendorManifest",
        "Teshin, Steel Path",
        "Relays",
    ),
    (
        "Hubs/EliteAlertVendorManifest",
        "Arbitration Honors",
        "Relays",
    ),
];

const VENDOR_PREFIX: &str = "/Lotus/Types/Game/VendorManifests/";

#[derive(Deserialize)]
struct RawSyndicate {
    name: String,
    #[serde(default)]
    favours: Vec<RawFavour>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFavour {
    store_item: String,
    #[serde(default)]
    standing_cost: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawVendor {
    #[serde(default)]
    is_dynamic: bool,
    items: Vec<RawVendorItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawVendorItem {
    store_item: String,
    #[serde(default)]
    item_prices: Vec<RawPrice>,
    #[serde(default)]
    platinum: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct RawPrice {
    #[serde(rename = "ItemCount")]
    count: u64,
    #[serde(rename = "ItemType")]
    kind: String,
}

fn item_path(store_item: &str) -> String {
    store_item.replacen("/StoreItems", "", 1)
}

/// Parses only the requested keys from a top-level JSON object, skipping all
/// other entries with zero allocations.
fn parse_filtered_map<V: serde::de::DeserializeOwned>(
    bytes: &[u8],
    wanted: &AHashSet<&str>,
    context: &'static str,
) -> Result<AHashMap<String, V>> {
    struct Seed<'a, V>(&'a AHashSet<&'a str>, std::marker::PhantomData<V>);
    impl<'de, V: serde::de::DeserializeOwned> DeserializeSeed<'de> for Seed<'_, V> {
        type Value = AHashMap<String, V>;
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<Self::Value, D::Error> {
            struct MapVisitor<'a, V>(&'a AHashSet<&'a str>, std::marker::PhantomData<V>);
            impl<'de, V: serde::de::DeserializeOwned> Visitor<'de> for MapVisitor<'_, V> {
                type Value = AHashMap<String, V>;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON object")
                }
                fn visit_map<M: MapAccess<'de>>(
                    self,
                    mut access: M,
                ) -> std::result::Result<Self::Value, M::Error> {
                    let mut out = AHashMap::with_capacity(self.0.len());
                    while let Some(k) = access.next_key::<Cow<'de, str>>()? {
                        if self.0.contains(k.as_ref()) {
                            let v = access.next_value::<V>()?;
                            out.insert(k.into_owned(), v);
                        } else {
                            access.next_value::<IgnoredAny>()?;
                        }
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_map(MapVisitor(self.0, std::marker::PhantomData))
        }
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    Seed(wanted, std::marker::PhantomData)
        .deserialize(&mut de)
        .context(context)
}

fn cache_source_paths() -> [PathBuf; 3] {
    let dir = catalog::cache_dir();
    [
        dir.join("ExportSyndicates.json"),
        dir.join("ExportVendors.json"),
        dir.join(format!("{DICT}.json")),
    ]
}

fn bin_cache_path() -> PathBuf {
    catalog::cache_dir().join("traders.bin")
}

fn header_bytes(fp: u64) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[0..4].copy_from_slice(TRADERS_MAGIC);
    h[4..8].copy_from_slice(&TRADERS_VERSION.to_le_bytes());
    h[8..16].copy_from_slice(&fp.to_le_bytes());
    h
}

fn load_bin(expected_fp: u64) -> Option<Vec<Shop>> {
    let head = header_bytes(expected_fp);
    let bytes = bincache::read_if_header(&bin_cache_path(), &head)?;
    let mut r = bincache::Reader::new(&bytes);
    r.take(16)?;
    let n_shops = r.len()?;
    let mut shops = Vec::with_capacity(n_shops);
    for _ in 0..n_shops {
        let name = r.string()?;
        let place_idx = r.u8()? as usize;
        let place = *PLACES.get(place_idx)?;
        let kind = match r.u8()? {
            0 => ShopKind::Syndicate,
            1 => ShopKind::Vendor,
            _ => return None,
        };
        let rotates = r.bool()?;
        let n_offers = r.len()?;
        let mut offers = Vec::with_capacity(n_offers);
        for _ in 0..n_offers {
            let path = r.string()?;
            let cost = match r.u8()? {
                0 => Cost::Standing(r.u64()?),
                1 => {
                    let n = r.len()?;
                    let mut items = Vec::with_capacity(n);
                    for _ in 0..n {
                        items.push((r.string()?, r.u64()?));
                    }
                    Cost::Items(items)
                }
                2 => Cost::Ducats {
                    ducats: r.u64()?,
                    credits: r.u64()?,
                },
                3 => Cost::Varies,
                _ => return None,
            };
            offers.push(Offer { path, cost });
        }
        shops.push(Shop {
            name,
            place,
            kind,
            rotates,
            offers,
        });
    }
    r.is_eof().then_some(shops)
}

fn save_bin(fp: u64, shops: &[Shop]) {
    let mut w = bincache::Writer::with_capacity(64 << 10);
    for &b in &header_bytes(fp) {
        w.u8(b);
    }
    w.len(shops.len());
    for s in shops {
        w.str(&s.name);
        let place_idx = PLACES.iter().position(|&p| p == s.place).unwrap_or(0) as u8;
        w.u8(place_idx);
        w.u8(match s.kind {
            ShopKind::Syndicate => 0,
            ShopKind::Vendor => 1,
        });
        w.bool(s.rotates);
        w.len(s.offers.len());
        for o in &s.offers {
            w.str(&o.path);
            match &o.cost {
                Cost::Standing(n) => {
                    w.u8(0);
                    w.u64(*n);
                }
                Cost::Items(items) => {
                    w.u8(1);
                    w.len(items.len());
                    for (p, c) in items {
                        w.str(p);
                        w.u64(*c);
                    }
                }
                Cost::Ducats { ducats, credits } => {
                    w.u8(2);
                    w.u64(*ducats);
                    w.u64(*credits);
                }
                Cost::Varies => w.u8(3),
            }
        }
    }
    bincache::write_atomic(&bin_cache_path(), &w.into_bytes());
}

/// Builds the shops from the raw export files.
fn parse(syndicates_bytes: &[u8], vendors_bytes: &[u8], dict: &[u8]) -> Result<Vec<Shop>> {
    let wanted_syndicates: AHashSet<&str> = SYNDICATES.iter().map(|(k, _)| *k).collect();
    let vendor_keys: Vec<String> = VENDORS
        .iter()
        .map(|(m, _, _)| format!("{VENDOR_PREFIX}{m}"))
        .collect();
    let wanted_vendors: AHashSet<&str> = vendor_keys.iter().map(String::as_str).collect();

    let syndicates: AHashMap<String, RawSyndicate> =
        parse_filtered_map(syndicates_bytes, &wanted_syndicates, "parse ExportSyndicates.json")?;
    let mut vendors: AHashMap<String, RawVendor> =
        parse_filtered_map(vendors_bytes, &wanted_vendors, "parse ExportVendors.json")?;
    let wanted: AHashSet<String> = SYNDICATES
        .iter()
        .filter_map(|(k, _)| syndicates.get(*k).map(|s| s.name.clone()))
        .collect();
    let names = catalog::parse_dict_subset(dict, &wanted)?;

    let mut shops = Vec::with_capacity(SYNDICATES.len() + VENDORS.len());
    for (key, place) in SYNDICATES {
        let Some(s) = syndicates.get(*key) else {
            continue;
        };
        let name = names
            .get(&s.name)
            .map(|n| catalog::strip_tags(n))
            .unwrap_or_else(|| key.trim_end_matches("Syndicate").to_owned());
        let mut seen = AHashSet::with_capacity(s.favours.len());
        let offers = s
            .favours
            .iter()
            .filter(|f| seen.insert(f.store_item.as_str()))
            .map(|f| Offer {
                path: item_path(&f.store_item),
                cost: Cost::Standing(f.standing_cost),
            })
            .collect();
        shops.push(Shop {
            name,
            place,
            kind: ShopKind::Syndicate,
            rotates: false,
            offers,
        });
    }
    for (full_key, (_, name, place)) in vendor_keys.iter().zip(VENDORS) {
        let Some(v) = vendors.remove(full_key) else {
            continue;
        };
        let mut seen = AHashSet::with_capacity(v.items.len());
        let mut offers = Vec::with_capacity(v.items.len());
        for i in v.items {
            // Items sold for platinum are the daily gem deals, not trades.
            if i.platinum.is_some() {
                continue;
            }
            let path = item_path(&i.store_item);
            if !seen.insert(i.store_item) {
                continue;
            }
            offers.push(Offer {
                path,
                // Without a fixed price the shop rolls one each rotation.
                cost: if i.item_prices.is_empty() {
                    Cost::Varies
                } else {
                    Cost::Items(
                        i.item_prices
                            .into_iter()
                            .map(|p| (p.kind, p.count))
                            .collect(),
                    )
                },
            });
        }
        shops.push(Shop {
            name: (*name).to_owned(),
            place,
            kind: ShopKind::Vendor,
            rotates: v.is_dynamic,
            offers,
        });
    }
    Ok(shops)
}

/// Loads the shops, downloading the export files when missing or when
/// `refresh` is set.
pub fn load(refresh: bool) -> Result<Vec<Shop>> {
    let sources = cache_source_paths();
    if !refresh {
        let fp = bincache::fingerprint(&sources);
        if let Some(cached) = load_bin(fp) {
            return Ok(cached);
        }
    }
    let (syndicates, vendors, dict) = std::thread::scope(|s| {
        let a = s.spawn(|| catalog::read_export_bytes("ExportSyndicates", refresh));
        let b = s.spawn(|| catalog::read_export_bytes("ExportVendors", refresh));
        let c = s.spawn(|| catalog::read_export_bytes(DICT, false));
        (a.join().unwrap(), b.join().unwrap(), c.join().unwrap())
    });
    let shops = parse(&syndicates?, &vendors?, &dict?)?;
    save_bin(bincache::fingerprint(&sources), &shops);
    Ok(shops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_standing_tag_and_random_costs() {
        let syndicates = br#"{
            "SolarisSyndicate": {"name": "/Lang/Solaris", "favours": [
                {"storeItem": "/Lotus/StoreItems/Upgrades/Pax", "standingCost": 5000},
                {"storeItem": "/Lotus/StoreItems/Upgrades/Pax", "standingCost": 5000}
            ]}
        }"#;
        let vendors = br#"{
            "/Lotus/Types/Game/VendorManifests/Solaris/ConservationRewardsManifest": {
                "randomItemPricesPerBin": [[]],
                "items": [
                {"storeItem": "/Lotus/StoreItems/Upgrades/Claws", "itemPrices": [
                    {"ItemCount": 3, "ItemType": "/Tag/Uncommon"},
                    {"ItemCount": 3, "ItemType": "/Tag/Rare"}
                ]}
            ]},
            "/Lotus/Types/Game/VendorManifests/Duviri/AcrithisVendorManifest": {
                "isDynamic": true, "randomItemPricesPerBin": [[]],
                "items": [{"storeItem": "/Lotus/StoreItems/Upgrades/Arcane", "itemPrices": []}]
            },
            "/Lotus/Types/Game/VendorManifests/Ostron/ProspectorVendorManifest": {"items": [
                {"storeItem": "/Lotus/StoreItems/Gem", "platinum": {"minValue": 5, "maxValue": 10}}
            ]}
        }"#;
        let dict = br#"{"/Lang/Solaris": "Solaris United"}"#;
        let shops = parse(syndicates, vendors, dict).unwrap();

        let solaris = &shops[0];
        assert_eq!(solaris.name, "Solaris United");
        assert_eq!(solaris.offers.len(), 1);
        assert_eq!(solaris.offers[0].path, "/Lotus/Upgrades/Pax");
        assert_eq!(solaris.offers[0].cost.units(), Some(5000));

        let business = shops.iter().find(|s| s.name == "The Business").unwrap();
        assert_eq!(business.offers[0].cost.units(), Some(6));

        let acrithis = shops.iter().find(|s| s.name == "Acrithis").unwrap();
        assert!(acrithis.rotates);
        assert_eq!(acrithis.offers[0].cost, Cost::Varies);
        assert!(!shops.iter().any(|s| s.name.contains("Suumbaat")));
        assert!(shops.iter().all(|s| PLACES.contains(&s.place)));
    }
}
