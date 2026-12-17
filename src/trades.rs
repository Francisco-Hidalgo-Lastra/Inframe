//! Detects completed in-game trades from Warframe's `EE.log` and plans the
//! matching updates or removals for active warframe.market sell orders.
//!
//! When you accept a trade in game, Warframe logs the confirmation dialog:
//!
//! ```text
//! Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:
//! \rValkyr Prime Blueprint
//! \rValkyr Prime Systems Blueprint
//! \rValkyr Prime Neuroptics Blueprint
//! \rValkyr Prime Chassis Blueprint
//!
//! and will receive from SomePlayer\u{e000} the following:
//! \rPlatinum x 70, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)
//! ```
//!
//! A trade is only emitted once the server confirms it with
//! `Dialog::CreateOk(description=The trade was successful!, ...)`. Cancelled or
//! failed trades are discarded.

use std::cmp::Ordering;

use ahash::{AHashMap, AHashSet};

use crate::catalog::Catalog;
use crate::wfm::{ItemIndex, ItemInfo, MyOrder};

const OFFER_START: &str =
    "Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:";
const RECEIVE_MARKER: &str = "and will receive from ";
const RECEIVE_SUFFIX: &str = " the following:";
const DIALOG_TAIL: &str = ", title=";
const TRADE_SUCCESS: &str = "Dialog::CreateOk(description=The trade was successful!";
const TRADE_CANCELLED: &str = "Dialog::CreateOk(description=The trade was cancelled";
const TRADE_FAILED: &str = "Dialog::CreateOk(description=The trade failed";
const MENU_CANCEL: &str = "Dialog.lua: SendResult_MENU_CANCEL()";
const SEND_CANCEL: &str = "Dialog.lua: Dialog::SendResult(5)";
const TRADE_CLOSED: &str = "Trade.lua: DBG: HudVis 0";

/// Warframe's filled arcane rank pip in its Private Use Area icon font.
const ARCANE_RANK_PIP: char = '\u{e07a}';

/// Safety limit on lines inside one confirmation dialog so a truncated log line
/// can never leave the parser stuck in reading mode.
const MAX_DIALOG_LINES: usize = 32;

/// One item offered or received in a trade confirmation dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TradedItem {
    /// Clean English item name (without rank, refinement, or stack suffix).
    pub name: String,
    /// Mod or arcane rank when shown in the log (`(RARE RANK 0)` or `\u{e07a}` pips).
    pub rank: Option<u64>,
    /// Relic refinement subtype (e.g. `"radiant"`), when shown in the log.
    pub subtype: Option<String>,
    /// Number of copies in this entry (1 unless ` x <N>` was present).
    pub quantity: u64,
}

/// A completed in-game trade confirmed by `The trade was successful!`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trade {
    pub partner: String,
    pub offered: Vec<TradedItem>,
    pub offered_platinum: u64,
    pub received: Vec<TradedItem>,
    pub received_platinum: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedEntry {
    Platinum(u64),
    Item(TradedItem),
}

fn is_pua(c: char) -> bool {
    ('\u{e000}'..='\u{f8ff}').contains(&c)
}

/// Strips a trailing ` x <N>` (case-insensitive) stack count if present.
fn split_trailing_qty(s: &str) -> (&str, u64) {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return (s, 1);
    }
    let digit_start = bytes
        .iter()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |i| i + 1);
    if digit_start == bytes.len() || digit_start < 3 {
        return (s, 1);
    }
    let sep = &s[..digit_start];
    let rest = if let Some(r) = sep.strip_suffix(" x ").or_else(|| sep.strip_suffix(" X ")) {
        r
    } else if let Some(r) = sep.strip_suffix(" x").or_else(|| sep.strip_suffix(" X")) {
        r
    } else {
        return (s, 1);
    };
    match s[digit_start..].parse::<u64>() {
        Ok(n) if n > 0 => (rest.trim_end(), n),
        _ => (s, 1),
    }
}

/// Strips a trailing `(... RANK <N>)` mod suffix such as `(RARE RANK 0)`.
fn split_mod_rank(s: &str) -> (&str, Option<u64>) {
    let Some(no_close) = s.strip_suffix(')') else {
        return (s, None);
    };
    let Some(open) = no_close.rfind('(') else {
        return (s, None);
    };
    let inner = no_close[open + 1..].trim();
    let upper = inner.to_ascii_uppercase();
    let Some(rank_pos) = upper.rfind("RANK ") else {
        return (s, None);
    };
    let digits = inner[rank_pos + 5..].trim();
    let Ok(rank) = digits.parse::<u64>() else {
        return (s, None);
    };
    (s[..open].trim_end(), Some(rank))
}

/// Strips trailing Private Use Area glyphs used for arcane rank pips (`\u{e07a}`).
fn split_arcane_pips(s: &str) -> (&str, Option<u64>) {
    let mut trimmed = s.trim_end();
    let mut pips = 0u64;
    let mut had_pua = false;
    while let Some(c) = trimmed.chars().next_back() {
        if is_pua(c) {
            had_pua = true;
            if c == ARCANE_RANK_PIP {
                pips += 1;
            }
            trimmed = &trimmed[..trimmed.len() - c.len_utf8()];
        } else {
            break;
        }
    }
    if had_pua {
        (trimmed.trim_end(), Some(pips))
    } else {
        (s, None)
    }
}

/// Strips a trailing relic refinement tag such as `[Radiant]` or `(Radiant)`.
fn split_relic_refinement(s: &str) -> (&str, Option<&'static str>) {
    let (inner, prefix) = if let Some(no_close) = s.strip_suffix(']') {
        let Some(open) = no_close.rfind('[') else {
            return (s, None);
        };
        (&no_close[open + 1..], &s[..open])
    } else if let Some(no_close) = s.strip_suffix(')') {
        let Some(open) = no_close.rfind('(') else {
            return (s, None);
        };
        (&no_close[open + 1..], &s[..open])
    } else {
        return (s, None);
    };
    let sub = match inner.trim().to_ascii_lowercase().as_str() {
        "intact" => "intact",
        "exceptional" => "exceptional",
        "flawless" => "flawless",
        "radiant" => "radiant",
        _ => return (s, None),
    };
    (prefix.trim_end(), Some(sub))
}

fn parse_entry(raw: &str) -> Option<ParsedEntry> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (s, quantity) = split_trailing_qty(s);
    if s.eq_ignore_ascii_case("platinum") {
        return Some(ParsedEntry::Platinum(quantity));
    }
    let (s, mod_rank) = split_mod_rank(s);
    let (s, arcane_rank) = if mod_rank.is_none() {
        split_arcane_pips(s)
    } else {
        (s, None)
    };
    let (s, subtype) = split_relic_refinement(s);
    let name = s.trim_end_matches(|c: char| is_pua(c) || c.is_whitespace()).trim();
    if name.is_empty() {
        return None;
    }
    Some(ParsedEntry::Item(TradedItem {
        name: name.to_owned(),
        rank: mod_rank.or(arcane_rank),
        subtype: subtype.map(str::to_owned),
        quantity,
    }))
}

fn parse_partner(line: &str) -> Option<String> {
    let after = line.split_once(RECEIVE_MARKER)?.1;
    let raw = after.split_once(RECEIVE_SUFFIX).map_or(after, |(p, _)| p);
    let clean = raw
        .trim()
        .trim_end_matches(|c: char| is_pua(c) || c.is_whitespace())
        .trim();
    Some(clean.to_owned())
}

fn build_trade(partner: String, offered_raw: Vec<String>, received_raw: Vec<String>) -> Trade {
    let mut offered = Vec::new();
    let mut offered_platinum = 0u64;
    for raw in offered_raw {
        match parse_entry(&raw) {
            Some(ParsedEntry::Platinum(p)) => offered_platinum = offered_platinum.saturating_add(p),
            Some(ParsedEntry::Item(it)) => offered.push(it),
            None => {}
        }
    }
    let mut received = Vec::new();
    let mut received_platinum = 0u64;
    for raw in received_raw {
        match parse_entry(&raw) {
            Some(ParsedEntry::Platinum(p)) => received_platinum = received_platinum.saturating_add(p),
            Some(ParsedEntry::Item(it)) => received.push(it),
            None => {}
        }
    }
    Trade {
        partner,
        offered,
        offered_platinum,
        received,
        received_platinum,
    }
}

#[derive(Default)]
enum ParseState {
    #[default]
    Idle,
    ReadingOffered {
        offered_raw: Vec<String>,
        lines_seen: usize,
    },
    ReadingReceived {
        offered_raw: Vec<String>,
        partner: String,
        received_raw: Vec<String>,
        lines_seen: usize,
    },
    AwaitingResult(Trade),
}

/// Incremental `EE.log` state machine that emits each confirmed trade once
/// `The trade was successful!` appears.
#[derive(Default)]
pub struct Parser {
    state: ParseState,
}

impl Parser {
    pub fn reset(&mut self) {
        self.state = ParseState::Idle;
    }

    /// Feeds a batch of newly written `EE.log` lines and returns any trades
    /// confirmed in this batch.
    pub fn on_lines<S: AsRef<str>>(&mut self, lines: &[S]) -> Vec<Trade> {
        let mut completed = Vec::new();
        for line in lines {
            if let Some(trade) = self.on_line(line.as_ref()) {
                completed.push(trade);
            }
        }
        completed
    }

    fn on_line(&mut self, line: &str) -> Option<Trade> {
        // A new trade confirmation dialog always supersedes any older pending one.
        if let Some((_, rest)) = line.split_once(OFFER_START) {
            let mut offered_raw = Vec::new();
            let rest = rest.trim();
            if !rest.is_empty() {
                if let Some((before_recv, recv_part)) = rest.split_once(RECEIVE_MARKER) {
                    if !before_recv.trim().is_empty() {
                        offered_raw.push(before_recv.trim().to_owned());
                    }
                    let fake_recv_line = format!("{RECEIVE_MARKER}{recv_part}");
                    let partner = parse_partner(&fake_recv_line).unwrap_or_default();
                    let after_suffix = fake_recv_line
                        .split_once(RECEIVE_SUFFIX)
                        .map_or("", |(_, a)| a);
                    if let Some((before_tail, _)) = after_suffix.split_once(DIALOG_TAIL) {
                        let received_raw = if before_tail.trim().is_empty() {
                            Vec::new()
                        } else {
                            vec![before_tail.trim().to_owned()]
                        };
                        self.state = ParseState::AwaitingResult(build_trade(
                            partner,
                            offered_raw,
                            received_raw,
                        ));
                        return None;
                    }
                    self.state = ParseState::ReadingReceived {
                        offered_raw,
                        partner,
                        received_raw: Vec::new(),
                        lines_seen: 0,
                    };
                    return None;
                }
                offered_raw.push(rest.to_owned());
            }
            self.state = ParseState::ReadingOffered {
                offered_raw,
                lines_seen: 0,
            };
            return None;
        }

        match &mut self.state {
            ParseState::Idle => None,
            ParseState::ReadingOffered {
                offered_raw,
                lines_seen,
            } => {
                *lines_seen += 1;
                if *lines_seen > MAX_DIALOG_LINES || line.contains("Dialog::Create") {
                    self.state = ParseState::Idle;
                    return None;
                }
                if line.contains(RECEIVE_MARKER) {
                    let partner = parse_partner(line).unwrap_or_default();
                    let after_suffix = line
                        .split_once(RECEIVE_SUFFIX)
                        .map_or("", |(_, a)| a);
                    let offered = std::mem::take(offered_raw);
                    if let Some((before_tail, _)) = after_suffix.split_once(DIALOG_TAIL) {
                        let received_raw = if before_tail.trim().is_empty() {
                            Vec::new()
                        } else {
                            vec![before_tail.trim().to_owned()]
                        };
                        self.state = ParseState::AwaitingResult(build_trade(
                            partner,
                            offered,
                            received_raw,
                        ));
                    } else {
                        let mut received_raw = Vec::new();
                        if !after_suffix.trim().is_empty() {
                            received_raw.push(after_suffix.trim().to_owned());
                        }
                        self.state = ParseState::ReadingReceived {
                            offered_raw: offered,
                            partner,
                            received_raw,
                            lines_seen: 0,
                        };
                    }
                    return None;
                }
                if let Some((before_tail, _)) = line.split_once(DIALOG_TAIL) {
                    if !before_tail.trim().is_empty() {
                        offered_raw.push(before_tail.trim().to_owned());
                    }
                    let offered = std::mem::take(offered_raw);
                    self.state =
                        ParseState::AwaitingResult(build_trade(String::new(), offered, Vec::new()));
                    return None;
                }
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    offered_raw.push(trimmed.to_owned());
                }
                None
            }
            ParseState::ReadingReceived {
                offered_raw,
                partner,
                received_raw,
                lines_seen,
            } => {
                *lines_seen += 1;
                if *lines_seen > MAX_DIALOG_LINES || line.contains("Dialog::Create") {
                    self.state = ParseState::Idle;
                    return None;
                }
                if let Some((before_tail, _)) = line.split_once(DIALOG_TAIL) {
                    if !before_tail.trim().is_empty() {
                        received_raw.push(before_tail.trim().to_owned());
                    }
                    let offered = std::mem::take(offered_raw);
                    let partner = std::mem::take(partner);
                    let received = std::mem::take(received_raw);
                    self.state =
                        ParseState::AwaitingResult(build_trade(partner, offered, received));
                    return None;
                }
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    received_raw.push(trimmed.to_owned());
                }
                None
            }
            ParseState::AwaitingResult(_) => {
                if line.contains(TRADE_SUCCESS) {
                    let prev = std::mem::replace(&mut self.state, ParseState::Idle);
                    if let ParseState::AwaitingResult(trade) = prev {
                        return Some(trade);
                    }
                } else if line.contains(MENU_CANCEL)
                    || line.contains(SEND_CANCEL)
                    || line.contains(TRADE_CANCELLED)
                    || line.contains(TRADE_FAILED)
                    || line.contains(TRADE_CLOSED)
                {
                    self.state = ParseState::Idle;
                }
                None
            }
        }
    }
}

/// Exact part recipes for Prime sets, built from `Catalog::sets()`, keyed by
/// lowercased warframe.market set name (e.g. `"kogake prime set"`).
#[derive(Default)]
pub struct SetRecipes {
    by_set_name: AHashMap<String, Vec<(String, u64)>>,
}

impl SetRecipes {
    pub fn from_catalog(cat: &Catalog) -> Self {
        let results: AHashSet<&str> = cat.sets().iter().map(|s| s.result.as_str()).collect();
        let mut by_set_name = AHashMap::with_capacity(cat.sets().len());
        for def in cat.sets() {
            let base_name = cat.name(&def.result);
            if base_name.is_empty() {
                continue;
            }
            let set_key = format!("{} set", base_name.to_lowercase());
            let mut parts: Vec<(String, u64)> = Vec::with_capacity(def.parts.len() + 1);
            let add_part = |parts: &mut Vec<(String, u64)>, name: String, qty: u64| {
                if name.is_empty() || qty == 0 {
                    return;
                }
                if let Some((_, c)) = parts.iter_mut().find(|(n, _)| *n == name) {
                    *c += qty;
                } else {
                    parts.push((name, qty));
                }
            };
            add_part(&mut parts, cat.name(&def.blueprint).to_lowercase(), 1);
            for p in &def.parts {
                // Skip sub-sets (e.g. Bronco Prime inside Akbronco Prime): they are
                // traded separately, not as built weapons in the same trade.
                if results.contains(p.path.as_str()) {
                    continue;
                }
                add_part(&mut parts, cat.name(&p.path).to_lowercase(), p.needed);
            }
            if !parts.is_empty() {
                by_set_name.insert(set_key, parts);
            }
        }
        Self { by_set_name }
    }

    pub fn parts_for(&self, set_name_lower: &str) -> Option<&[(String, u64)]> {
        self.by_set_name.get(set_name_lower).map(Vec::as_slice)
    }
}

/// What to do to one matching sell order on warframe.market.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderAction {
    /// Decrement quantity from `from` to `to` (`PATCH /v2/order/{id}`).
    Decrement { from: u64, to: u64 },
    /// Sold out (`sold >= quantity`); delete the order (`DELETE /v2/order/{id}`).
    Remove,
}

/// One planned order update derived from a completed trade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedChange {
    pub order_id: String,
    pub item_name: String,
    pub rank: Option<u64>,
    pub subtype: Option<String>,
    pub sold: u64,
    pub action: OrderAction,
}

impl PlannedChange {
    /// Human-readable description shown in trade sync notifications.
    pub fn describe(&self) -> String {
        let mut label = self.item_name.clone();
        if let Some(r) = self.rank {
            label.push_str(&format!(" (rank {r})"));
        }
        if let Some(sub) = &self.subtype {
            label.push_str(&format!(" ({sub})"));
        }
        match self.action {
            OrderAction::Remove => format!("Removed {label}"),
            OrderAction::Decrement { from, to } => format!("{label}: qty {from} → {to}"),
        }
    }
}

struct PoolItem {
    lower_name: String,
    rank: Option<u64>,
    subtype: Option<String>,
    remaining: u64,
}

fn pool_available(pool: &[PoolItem], lower_name: &str) -> u64 {
    pool.iter()
        .filter(|p| p.lower_name == lower_name && p.rank.is_none() && p.subtype.is_none())
        .map(|p| p.remaining)
        .sum()
}

fn pool_consume(pool: &mut [PoolItem], lower_name: &str, mut count: u64) {
    for p in pool.iter_mut() {
        if count == 0 {
            break;
        }
        if p.lower_name == lower_name && p.rank.is_none() && p.subtype.is_none() && p.remaining > 0
        {
            let take = p.remaining.min(count);
            p.remaining -= take;
            count -= take;
        }
    }
}

/// Fallback set parts from `ItemIndex` for non-prime sets (e.g. Wolf Sledge Set,
/// Mantis Set) or newly released Prime sets missing from an older `ExportRecipes`.
fn fallback_set_parts<'a>(set_info: &ItemInfo, items: &'a ItemIndex) -> Vec<String> {
    let Some(base_slug) = set_info.slug.strip_suffix("_set") else {
        return Vec::new();
    };
    let prefix = format!("{base_slug}_");
    let mut parts: Vec<String> = items
        .all()
        .filter(|it| {
            it.slug != set_info.slug
                && it.slug.starts_with(&prefix)
                && !it.slug.ends_with("_set")
                && !it.slug.ends_with("_relic")
        })
        .map(|it| it.name.to_lowercase())
        .collect();
    parts.sort_unstable();
    parts.dedup();
    parts
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct MatchKey {
    item_id: String,
    rank: Option<u64>,
    subtype: Option<String>,
}

/// Resolves a trade's offered items against the account's active (visible) sell
/// orders and returns the exact order deletions and quantity decrements to apply.
pub fn plan_order_updates(
    trade: &Trade,
    orders: &[MyOrder],
    items: &ItemIndex,
    sets: &SetRecipes,
) -> Vec<PlannedChange> {
    if trade.offered.is_empty() {
        return Vec::new();
    }

    // Aggregate identical offered entries into a mutable pool.
    let mut pool: Vec<PoolItem> = Vec::with_capacity(trade.offered.len());
    for it in &trade.offered {
        if it.quantity == 0 {
            continue;
        }
        let lower_name = it.name.to_lowercase();
        if let Some(existing) = pool.iter_mut().find(|p| {
            p.lower_name == lower_name && p.rank == it.rank && p.subtype == it.subtype
        }) {
            existing.remaining = existing.remaining.saturating_add(it.quantity);
        } else {
            pool.push(PoolItem {
                lower_name,
                rank: it.rank,
                subtype: it.subtype.clone(),
                remaining: it.quantity,
            });
        }
    }

    // Only consider active (visible) sell orders with remaining quantity.
    let active_sells: Vec<(&MyOrder, &ItemInfo)> = orders
        .iter()
        .filter(|o| o.sell && o.visible && o.quantity > 0)
        .filter_map(|o| Some((o, items.by_id(&o.item_id)?)))
        .collect();
    if active_sells.is_empty() {
        return Vec::new();
    }

    let mut matched: Vec<(MatchKey, u64)> = Vec::new();
    let add_match = |matched: &mut Vec<(MatchKey, u64)>, key: MatchKey, qty: u64| {
        if qty == 0 {
            return;
        }
        if let Some((_, c)) = matched.iter_mut().find(|(k, _)| *k == key) {
            *c = c.saturating_add(qty);
        } else {
            matched.push((key, qty));
        }
    };

    // Pass 1: Match active SET sell orders first so a traded Prime/weapon set
    // decrements the set listing rather than individual part listings.
    let mut seen_sets: AHashSet<&str> = AHashSet::new();
    let mut set_candidates: Vec<&ItemInfo> = active_sells
        .iter()
        .map(|(_, info)| *info)
        .filter(|info| info.slug.ends_with("_set") && seen_sets.insert(info.id.as_str()))
        .collect();
    // Deterministic ordering (more parts first, then by slug).
    set_candidates.sort_by(|a, b| a.slug.cmp(&b.slug));

    for set_info in set_candidates {
        let lower_set = set_info.name.to_lowercase();
        if let Some(recipe) = sets.parts_for(&lower_set) {
            let sets_sold = recipe
                .iter()
                .map(|(part, needed)| pool_available(&pool, part) / (*needed).max(1))
                .min()
                .unwrap_or(0);
            if sets_sold > 0 {
                for (part, needed) in recipe {
                    pool_consume(&mut pool, part, sets_sold * (*needed));
                }
                add_match(
                    &mut matched,
                    MatchKey {
                        item_id: set_info.id.clone(),
                        rank: None,
                        subtype: None,
                    },
                    sets_sold,
                );
            }
        } else {
            let fallback_parts = fallback_set_parts(set_info, items);
            if fallback_parts.len() >= 2 {
                let sets_sold = fallback_parts
                    .iter()
                    .map(|part| pool_available(&pool, part))
                    .min()
                    .unwrap_or(0);
                if sets_sold > 0 {
                    for part in &fallback_parts {
                        pool_consume(&mut pool, part, sets_sold);
                    }
                    add_match(
                        &mut matched,
                        MatchKey {
                            item_id: set_info.id.clone(),
                            rank: None,
                            subtype: None,
                        },
                        sets_sold,
                    );
                }
            }
        }
    }

    // Pass 2: Match remaining offered items against individual sell orders.
    for p in &pool {
        if p.remaining == 0 {
            continue;
        }
        let (info, inferred_sub): (&ItemInfo, Option<&str>) =
            if let Some(info) = items.by_name(&p.lower_name) {
                (info, None)
            } else if let Some(stripped) = p.lower_name.strip_suffix(" blueprint")
                && let Some(info) = items.by_name(stripped)
                && info.subtypes.iter().any(|s| s == "blueprint")
            {
                (info, Some("blueprint"))
            } else {
                continue;
            };

        let target_rank = info.max_rank.map(|max| p.rank.unwrap_or(0).min(max));
        let target_subtype = if info.subtypes.is_empty() {
            None
        } else if let Some(sub) = p.subtype.as_deref().or(inferred_sub) {
            Some(sub.to_owned())
        } else if info.subtypes.iter().any(|s| s == "intact") {
            Some("intact".to_owned())
        } else if info.subtypes.iter().any(|s| s == "crafted") {
            Some("crafted".to_owned())
        } else {
            None
        };

        add_match(
            &mut matched,
            MatchKey {
                item_id: info.id.clone(),
                rank: target_rank,
                subtype: target_subtype,
            },
            p.remaining,
        );
    }

    // Pass 3: Apply each matched quantity to the best matching visible sell order(s).
    let single_match = matched.len() == 1;
    let mut used_orders: AHashSet<&str> = AHashSet::new();
    let mut changes = Vec::new();

    for (key, mut remaining_sold) in matched {
        let Some(info) = items.by_id(&key.item_id) else {
            continue;
        };
        let mut candidates: Vec<&MyOrder> = active_sells
            .iter()
            .filter_map(|(o, _)| {
                if o.item_id != key.item_id || used_orders.contains(o.id.as_str()) {
                    return None;
                }
                let rank_ok = match key.rank {
                    Some(r) => o.rank.unwrap_or(0) == r,
                    None => true,
                };
                let sub_ok = match key.subtype.as_deref() {
                    Some(s) => o.subtype.as_deref().is_none_or(|os| os == s),
                    None => true,
                };
                (rank_ok && sub_ok).then_some(*o)
            })
            .collect();

        if candidates.is_empty() {
            continue;
        }

        // Prefer an order whose price matches the received platinum when one item
        // was sold, otherwise pick the cheapest active sell order first.
        candidates.sort_by(|a, b| {
            if single_match && trade.received_platinum > 0 {
                let a_exact = a.platinum.saturating_mul(remaining_sold) == trade.received_platinum;
                let b_exact = b.platinum.saturating_mul(remaining_sold) == trade.received_platinum;
                match b_exact.cmp(&a_exact) {
                    Ordering::Equal => {}
                    ord => return ord,
                }
            }
            a.platinum.cmp(&b.platinum).then_with(|| a.id.cmp(&b.id))
        });

        for o in candidates {
            if remaining_sold == 0 {
                break;
            }
            used_orders.insert(o.id.as_str());
            let take = remaining_sold.min(o.quantity);
            remaining_sold -= take;
            let action = if take >= o.quantity {
                OrderAction::Remove
            } else {
                OrderAction::Decrement {
                    from: o.quantity,
                    to: o.quantity - take,
                }
            };
            changes.push(PlannedChange {
                order_id: o.id.clone(),
                item_name: info.name.clone(),
                rank: o.rank,
                subtype: o.subtype.clone(),
                sold: take,
                action,
            });
        }
    }

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, slug: &str, name: &str, max_rank: Option<u64>, subtypes: &[&str]) -> ItemInfo {
        ItemInfo {
            id: id.into(),
            slug: slug.into(),
            name: name.into(),
            max_rank,
            subtypes: subtypes.iter().map(|s| (*s).to_owned()).collect(),
            bulk_tradable: false,
            has_stars: false,
        }
    }

    fn sell_order(
        id: &str,
        item_id: &str,
        platinum: u64,
        quantity: u64,
        rank: Option<u64>,
        subtype: Option<&str>,
    ) -> MyOrder {
        MyOrder {
            id: id.into(),
            item_id: item_id.into(),
            sell: true,
            platinum,
            quantity,
            rank,
            subtype: subtype.map(str::to_owned),
            visible: true,
        }
    }

    #[test]
    fn parses_arcane_mod_and_prime_set_trades_from_ee_log() {
        let log = [
            // Arcane rank 5 with 5× U+E07A pips
            "923.191 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:",
            "\rCascadia Flare \u{e07a}\u{e07a}\u{e07a}\u{e07a}\u{e07a}\r",
            "\r",
            "and will receive from The1-N-Only-X\u{e002} the following:",
            "\rPlatinum x 25, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)",
            "926.526 Script [Info]: Dialog.lua: SendResult_MENU_SELECT()",
            "926.526 Script [Info]: Dialog.lua: Dialog::SendResult(4)",
            "927.484 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)",
            // Cancelled trade must NOT emit
            "1000.000 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:",
            "\rReinforced Bond (RARE RANK 0)\r",
            "\r",
            "and will receive from Canceller\u{e000} the following:",
            "\rPlatinum x 14, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)",
            "1002.000 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was cancelled by Canceller\u{e000}., title= leftItem=/Menu/Confirm_Item_Ok)",
            // Multi-part Prime set with duplicate parts (Kogake Prime)
            "5021.474 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:",
            "\rKogake Prime Blueprint",
            "\rKogake Prime Gauntlet",
            "\rKogake Prime Gauntlet",
            "\rKogake Prime Boot",
            "\rKogake Prime Boot\r",
            "\r",
            "and will receive from Hua_Hua_1123\u{e000} the following:",
            "\rPlatinum x 48, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)",
            "5025.714 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)",
            // Mod rank 0
            "4612.056 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:",
            "\rReinforced Bond (RARE RANK 0)\r",
            "\r",
            "and will receive from ddxtrme\u{e000} the following:",
            "\rPlatinum x 14, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)",
            "4616.272 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)",
        ];

        let mut parser = Parser::default();
        let trades = parser.on_lines(&log);
        assert_eq!(trades.len(), 3);

        assert_eq!(trades[0].partner, "The1-N-Only-X");
        assert_eq!(trades[0].received_platinum, 25);
        assert_eq!(
            trades[0].offered,
            vec![TradedItem {
                name: "Cascadia Flare".into(),
                rank: Some(5),
                subtype: None,
                quantity: 1,
            }]
        );

        assert_eq!(trades[1].partner, "Hua_Hua_1123");
        assert_eq!(trades[1].received_platinum, 48);
        assert_eq!(trades[1].offered.len(), 5);

        assert_eq!(trades[2].partner, "ddxtrme");
        assert_eq!(trades[2].received_platinum, 14);
        assert_eq!(
            trades[2].offered,
            vec![TradedItem {
                name: "Reinforced Bond".into(),
                rank: Some(0),
                subtype: None,
                quantity: 1,
            }]
        );
    }

    #[test]
    fn parses_relic_refinement_and_stacked_quantities() {
        assert_eq!(
            parse_entry("Lith C4 Relic [Radiant] x 2"),
            Some(ParsedEntry::Item(TradedItem {
                name: "Lith C4 Relic".into(),
                rank: None,
                subtype: Some("radiant".into()),
                quantity: 2,
            }))
        );
        assert_eq!(
            parse_entry("Meso K6 Relic"),
            Some(ParsedEntry::Item(TradedItem {
                name: "Meso K6 Relic".into(),
                rank: None,
                subtype: None,
                quantity: 1,
            }))
        );
        assert_eq!(parse_entry("Platinum x 120"), Some(ParsedEntry::Platinum(120)));
    }

    #[test]
    fn plans_set_removal_and_mod_quantity_decrement() {
        let index = ItemIndex::from_items(vec![
            info("i_kogake_set", "kogake_prime_set", "Kogake Prime Set", None, &[]),
            info("i_kogake_bp", "kogake_prime_blueprint", "Kogake Prime Blueprint", None, &[]),
            info("i_bond", "reinforced_bond", "Reinforced Bond", Some(5), &[]),
            info("i_flare", "cascadia_flare", "Cascadia Flare", Some(5), &[]),
            info("i_relic", "lith_c4_relic", "Lith C4 Relic", None, &["intact", "radiant"]),
        ]);
        let mut recipes = SetRecipes::default();
        recipes.by_set_name.insert(
            "kogake prime set".into(),
            vec![
                ("kogake prime blueprint".into(), 1),
                ("kogake prime gauntlet".into(), 2),
                ("kogake prime boot".into(), 2),
            ],
        );

        let orders = vec![
            sell_order("o_set", "i_kogake_set", 48, 1, None, None),
            // Separate BP listing must NOT be touched when the full set is sold.
            sell_order("o_bp", "i_kogake_bp", 15, 2, None, None),
            sell_order("o_bond_r0", "i_bond", 14, 3, Some(0), None),
            sell_order("o_bond_r5", "i_bond", 40, 1, Some(5), None),
            sell_order("o_flare_r5", "i_flare", 25, 2, Some(5), None),
            sell_order("o_flare_r0", "i_flare", 2, 10, Some(0), None),
            sell_order("o_relic_intact", "i_relic", 5, 4, None, Some("intact")),
        ];

        // Trade 1: Kogake Prime Set -> removes o_set, leaves o_bp untouched.
        let t_set = Trade {
            partner: "Buyer".into(),
            offered: vec![
                TradedItem { name: "Kogake Prime Blueprint".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Kogake Prime Gauntlet".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Kogake Prime Gauntlet".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Kogake Prime Boot".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Kogake Prime Boot".into(), rank: None, subtype: None, quantity: 1 },
            ],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 48,
        };
        let changes = plan_order_updates(&t_set, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_set");
        assert_eq!(changes[0].action, OrderAction::Remove);

        // Trade 2: Reinforced Bond rank 0 -> decrements o_bond_r0 from 3 to 2, ignores r5.
        let t_mod = Trade {
            partner: "Buyer".into(),
            offered: vec![TradedItem {
                name: "Reinforced Bond".into(),
                rank: Some(0),
                subtype: None,
                quantity: 1,
            }],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 14,
        };
        let changes = plan_order_updates(&t_mod, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_bond_r0");
        assert_eq!(changes[0].action, OrderAction::Decrement { from: 3, to: 2 });

        // Trade 3: Cascadia Flare rank 5 -> decrements o_flare_r5 from 2 to 1, ignores r0.
        let t_arcane_r5 = Trade {
            partner: "Buyer".into(),
            offered: vec![TradedItem {
                name: "Cascadia Flare".into(),
                rank: Some(5),
                subtype: None,
                quantity: 1,
            }],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 25,
        };
        let changes = plan_order_updates(&t_arcane_r5, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_flare_r5");
        assert_eq!(changes[0].action, OrderAction::Decrement { from: 2, to: 1 });

        // Trade 4: Unranked Cascadia Flare (no pips) -> matches rank 0 order.
        let t_arcane_r0 = Trade {
            partner: "Buyer".into(),
            offered: vec![TradedItem {
                name: "Cascadia Flare".into(),
                rank: None,
                subtype: None,
                quantity: 3,
            }],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 6,
        };
        let changes = plan_order_updates(&t_arcane_r0, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_flare_r0");
        assert_eq!(changes[0].action, OrderAction::Decrement { from: 10, to: 7 });

        // Trade 5: Intact relic without bracket -> matches intact subtype.
        let t_relic = Trade {
            partner: "Buyer".into(),
            offered: vec![TradedItem {
                name: "Lith C4 Relic".into(),
                rank: None,
                subtype: None,
                quantity: 4,
            }],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 20,
        };
        let changes = plan_order_updates(&t_relic, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_relic_intact");
        assert_eq!(changes[0].action, OrderAction::Remove);
    }

    #[test]
    fn prefers_exact_price_match_among_duplicate_orders_and_ignores_hidden_and_buy() {
        let index = ItemIndex::from_items(vec![info(
            "i_bond",
            "reinforced_bond",
            "Reinforced Bond",
            Some(5),
            &[],
        )]);
        let recipes = SetRecipes::default();
        let orders = vec![
            MyOrder {
                id: "o_buy".into(),
                item_id: "i_bond".into(),
                sell: false,
                platinum: 14,
                quantity: 1,
                rank: Some(0),
                subtype: None,
                visible: true,
            },
            MyOrder {
                id: "o_hidden".into(),
                item_id: "i_bond".into(),
                sell: true,
                platinum: 14,
                quantity: 1,
                rank: Some(0),
                subtype: None,
                visible: false,
            },
            sell_order("o_cheap", "i_bond", 10, 1, Some(0), None),
            sell_order("o_exact", "i_bond", 14, 1, Some(0), None),
        ];

        let trade = Trade {
            partner: "Buyer".into(),
            offered: vec![TradedItem {
                name: "Reinforced Bond".into(),
                rank: Some(0),
                subtype: None,
                quantity: 1,
            }],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 14,
        };
        let changes = plan_order_updates(&trade, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_exact");
        assert_eq!(changes[0].action, OrderAction::Remove);
    }

    #[test]
    fn fallback_matches_non_prime_set_without_catalog_recipe() {
        let index = ItemIndex::from_items(vec![
            info("i_set", "wolf_sledge_set", "Wolf Sledge Set", None, &[]),
            info("i_bp", "wolf_sledge_blueprint", "Wolf Sledge Blueprint", None, &[]),
            info("i_head", "wolf_sledge_head", "Wolf Sledge Head", None, &[]),
            info("i_handle", "wolf_sledge_handle", "Wolf Sledge Handle", None, &[]),
            info("i_motor", "wolf_sledge_motor", "Wolf Sledge Motor", None, &[]),
        ]);
        let recipes = SetRecipes::default();
        let orders = vec![sell_order("o_wolf", "i_set", 150, 2, None, None)];

        let trade = Trade {
            partner: "Buyer".into(),
            offered: vec![
                TradedItem { name: "Wolf Sledge Blueprint".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Wolf Sledge Head".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Wolf Sledge Handle".into(), rank: None, subtype: None, quantity: 1 },
                TradedItem { name: "Wolf Sledge Motor".into(), rank: None, subtype: None, quantity: 1 },
            ],
            offered_platinum: 0,
            received: Vec::new(),
            received_platinum: 150,
        };
        let changes = plan_order_updates(&trade, &orders, &index, &recipes);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].order_id, "o_wolf");
        assert_eq!(changes[0].action, OrderAction::Decrement { from: 2, to: 1 });
    }

    #[test]
    fn handles_chunked_polls_reoffers_user_cancel_and_order_spillover() {
        let mut parser = Parser::default();
        // Split across multiple 1-line polls as LogTail might do.
        assert!(parser.on_lines(&[
            "10.0 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:"
        ]).is_empty());
        assert!(parser.on_lines(&["\rReinforced Bond (RARE RANK 0)\r"]).is_empty());
        assert!(parser.on_lines(&["\r"]).is_empty());
        assert!(parser.on_lines(&["and will receive from Alice\u{e000} the following:"]).is_empty());
        assert!(parser.on_lines(&[
            "\rPlatinum x 10, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)"
        ]).is_empty());
        // User cancels the confirmation dialog.
        assert!(parser.on_lines(&["11.0 Script [Info]: Dialog.lua: SendResult_MENU_CANCEL()"]).is_empty());
        // A stray success later without a pending offer must NOT emit.
        assert!(parser.on_lines(&[
            "12.0 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)"
        ]).is_empty());

        // Re-offer with 2 copies for 27p (13p + 14p) and confirm.
        let batch = [
            "20.0 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:",
            "\rReinforced Bond (RARE RANK 0)",
            "\rReinforced Bond (RARE RANK 0)\r",
            "\r",
            "and will receive from Alice\u{e000} the following:",
            "\rPlatinum x 27, title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)",
            "22.0 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)",
        ];
        let trades = parser.on_lines(&batch);
        assert_eq!(trades.len(), 1);

        // Spillover across two sell orders: cheapest o1 (qty 1) removed, o2 (qty 2) decremented to 1.
        let index = ItemIndex::from_items(vec![info(
            "i_bond",
            "reinforced_bond",
            "Reinforced Bond",
            Some(5),
            &[],
        )]);
        let recipes = SetRecipes::default();
        let orders = vec![
            sell_order("o1", "i_bond", 13, 1, Some(0), None),
            sell_order("o2", "i_bond", 14, 2, Some(0), None),
        ];
        let changes = plan_order_updates(&trades[0], &orders, &index, &recipes);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].order_id, "o1");
        assert_eq!(changes[0].action, OrderAction::Remove);
        assert_eq!(changes[1].order_id, "o2");
        assert_eq!(changes[1].action, OrderAction::Decrement { from: 2, to: 1 });

        // Exact unit-price match (2 × 14p = 28p) picks o2 directly and removes it alone.
        let mut exact_trade = trades[0].clone();
        exact_trade.received_platinum = 28;
        let exact_changes = plan_order_updates(&exact_trade, &orders, &index, &recipes);
        assert_eq!(exact_changes.len(), 1);
        assert_eq!(exact_changes[0].order_id, "o2");
        assert_eq!(exact_changes[0].action, OrderAction::Remove);
    }

    /// Replays the local `EE.log` against real cached `Catalog` + `ItemIndex`:
    /// `cargo test replay_real_ee_log -- --ignored --nocapture`
    #[test]
    #[ignore = "reads local Warframe EE.log and Inframe cache"]
    fn replay_real_ee_log() {
        let log_path = crate::rewards::ee_log_path(0);
        let bytes = std::fs::read(&log_path).expect("read EE.log");
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();

        let mut parser = Parser::default();
        let trades = parser.on_lines(&lines);
        assert!(!trades.is_empty(), "expected trades in {}", log_path.display());

        let cat = Catalog::load(false).expect("load catalog");
        let recipes = SetRecipes::from_catalog(&cat);
        let index = ItemIndex::load().expect("load wfm items");

        // Create a mock visible sell order for every WFM item (at rank 0 and max_rank)
        // so we verify every single real trade resolves cleanly.
        let mut mock_orders = Vec::new();
        for (n, it) in index.all().enumerate() {
            if let Some(max) = it.max_rank {
                mock_orders.push(sell_order(&format!("o{n}_r0"), &it.id, 10, 5, Some(0), None));
                if max > 0 {
                    mock_orders.push(sell_order(&format!("o{n}_rmax"), &it.id, 50, 5, Some(max), None));
                }
            } else {
                let sub = it.subtypes.first().map(String::as_str);
                mock_orders.push(sell_order(&format!("o{n}"), &it.id, 50, 5, None, sub));
            }
        }

        println!("Parsed {} completed trades from EE.log:", trades.len());
        for (i, t) in trades.iter().enumerate() {
            let changes = plan_order_updates(t, &mock_orders, &index, &recipes);
            println!(
                "  #{:02} partner={:<18} +{:>3}p  offered={}  -> {:?}",
                i + 1,
                t.partner,
                t.received_platinum,
                t.offered.len(),
                changes.iter().map(PlannedChange::describe).collect::<Vec<_>>()
            );
            assert!(
                !changes.is_empty(),
                "trade #{} with {} had no matched order: {:?}",
                i + 1,
                t.partner,
                t.offered
            );
        }
    }
}
