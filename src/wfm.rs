//! Signing into warframe.market and managing the account's orders.
//!
//! warframe.market offers third parties no OAuth. Every client signs in
//! through `POST /v1/auth/signin` with `auth_type: "header"`, which returns
//! the token in the response's `Authorization` header. The v2 endpoints take
//! that token as `Authorization: Bearer <token>`. A token pasted from the
//! site's `JWT` cookie works the same way.
//!
//! The token is saved to `~/.local/share/inframe/wfm_token`, readable by the
//! owner only. The password is never saved.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ahash::AHashMap;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::{bincache, market};

const API: &str = "https://api.warframe.market";
const WFM_ITEMS_MAGIC: &[u8; 4] = b"IFWI";
const WFM_ITEMS_VERSION: u32 = 1;

/// The API allows 3 requests per second. We allow up to 3 requests in any
/// `WINDOW` (slightly above 1 s for safety margin), so small bursts go out
/// immediately in parallel while sustained bulk fetches stay under the limit.
const MAX_IN_WINDOW: usize = 3;
const WINDOW: Duration = Duration::from_millis(1050);

struct Pacer {
    slots: [Option<Instant>; MAX_IN_WINDOW],
    next: usize,
    backoff_until: Option<Instant>,
}

impl Pacer {
    const fn new() -> Self {
        Self {
            slots: [None; MAX_IN_WINDOW],
            next: 0,
            backoff_until: None,
        }
    }

    fn reserve(&mut self, now: Instant) -> Duration {
        let mut earliest = now;
        if let Some(prev) = self.slots[self.next] {
            earliest = earliest.max(prev + WINDOW);
        }
        if let Some(until) = self.backoff_until {
            earliest = earliest.max(until);
        }
        self.slots[self.next] = Some(earliest);
        self.next = (self.next + 1) % MAX_IN_WINDOW;
        earliest.saturating_duration_since(now)
    }

    fn backoff(&mut self, now: Instant, dur: Duration) {
        let until = now + dur;
        self.backoff_until = Some(self.backoff_until.map_or(until, |cur| cur.max(until)));
    }
}

static PACER: Mutex<Pacer> = Mutex::new(Pacer::new());

/// Reserves a rate-limit slot (at most 3 requests per 1.05 s) under the lock
/// and sleeps outside the mutex.
pub fn pace() {
    let wait = {
        let mut p = PACER.lock().unwrap_or_else(|e| e.into_inner());
        p.reserve(Instant::now())
    };
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

fn pace_backoff(dur: Duration) {
    let mut p = PACER.lock().unwrap_or_else(|e| e.into_inner());
    p.backoff(Instant::now(), dur);
}

fn token_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("wfm_token")
}

/// The token saved by the last sign-in, if any.
pub fn saved_token() -> Option<String> {
    let t = std::fs::read_to_string(token_path()).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn save_token(token: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = token_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("write {}", path.display()))?;
    f.write_all(token.as_bytes())?;
    Ok(())
}

pub fn forget_token() {
    let _ = std::fs::remove_file(token_path());
}

/// Strips "JWT " or "Bearer " and surrounding space from a token.
fn bare_token(s: &str) -> &str {
    let s = s.trim();
    let s = s.strip_prefix("JWT=").unwrap_or(s);
    s.split_once(' ').map_or(s, |(_, t)| t).trim()
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: String,
    pub ingame_name: String,
    pub platform: String,
    pub crossplay: bool,
}

/// A signed-in account. Requests that renew the token update it here and
/// on disk.
pub struct Session {
    token: Mutex<String>,
    pub user: User,
}

/// Reuses the shared `api.warframe.market` connection pool from `market.rs`
/// so TCP/TLS sockets stay alive across price lookups and account requests.
#[inline]
fn agent() -> &'static ureq::Agent {
    market::shared_agent()
}

/// "field: code" for each entry of an error body, such as
/// `{"error": {"inputs": {"platinum": "app.field.tooSmall"}}}`.
fn describe_error(status: u16, body: &[u8]) -> String {
    fn walk(v: &Value, key: &str, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    walk(v, k, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, key, out)),
            Value::String(s) => out.push(friendly(key, s)),
            _ => {}
        }
    }
    let mut parts = Vec::new();
    if let Ok(v) = serde_json::from_slice::<Value>(body)
        && let Some(e) = v.get("error").filter(|e| !e.is_null())
    {
        walk(e, "", &mut parts);
    }
    if parts.is_empty() {
        return match status {
            401 | 403 => "warframe.market refused the request. Sign in again.".into(),
            429 => "warframe.market is rate limiting requests. Try again in a minute.".into(),
            s => format!("warframe.market answered {s}"),
        };
    }
    parts.join(", ")
}

/// Plain text for the error codes a user can act on.
fn friendly(field: &str, code: &str) -> String {
    match code {
        "app.account.email_not_exist" => "No warframe.market account has that email".into(),
        "app.account.password_invalid" => "Wrong password".into(),
        "app.errors.unauthorized" => "warframe.market refused the token. Sign in again".into(),
        "app.field.tooSmall" => format!("{field} is too small"),
        "app.field.tooBig" => format!("{field} is too large"),
        _ if field.is_empty() || field == "request" => code.to_owned(),
        _ => format!("{field}: {code}"),
    }
}

#[derive(Clone, Copy)]
enum Body<'a> {
    None,
    Bytes(&'a [u8]),
}

/// Sends one request with pacing, retrying up to three times when the API
/// rate limits it. Returns the status, the body and the `Authorization`
/// response header.
fn send(
    method: &str,
    path: &str,
    auth: Option<&str>,
    platform: &str,
    crossplay: bool,
    body: Body<'_>,
) -> Result<(u16, Vec<u8>, Option<String>)> {
    let url = format!("{API}{path}");
    let auth_header = auth.map(|t| format!("Bearer {t}"));
    let crossplay_header = if crossplay { "true" } else { "false" };
    for attempt in 0.. {
        pace();
        macro_rules! headers {
            ($req:expr) => {{
                let mut r = $req
                    .header("Platform", platform)
                    .header("Crossplay", crossplay_header)
                    .header("Language", "en")
                    .header("Accept", "application/json");
                if let Some(a) = &auth_header {
                    r = r.header("Authorization", a);
                }
                r
            }};
        }
        let res = match (method, body) {
            ("GET", _) => headers!(agent().get(&url)).call(),
            ("DELETE", _) => headers!(agent().delete(&url)).call(),
            ("POST", Body::Bytes(b)) => headers!(agent().post(&url))
                .header("Content-Type", "application/json")
                .send(b),
            ("PATCH", Body::Bytes(b)) => headers!(agent().patch(&url))
                .header("Content-Type", "application/json")
                .send(b),
            _ => bail!("unsupported request {method} {path}"),
        };
        let mut resp = res.with_context(|| format!("{method} {url}"))?;
        let status = resp.status().as_u16();
        let renewed = resp
            .headers()
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .map(|s| bare_token(s).to_owned())
            .filter(|t| t.len() > 20);
        let bytes = resp.body_mut().with_config().limit(32 << 20).read_to_vec()?;
        if status == 429 && attempt < 3 {
            let delay = Duration::from_secs(1 + attempt);
            pace_backoff(delay);
            std::thread::sleep(delay);
            continue;
        }
        return Ok((status, bytes, renewed));
    }
    unreachable!()
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMe {
    id: String,
    #[serde(default)]
    ingame_name: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    crossplay: Option<bool>,
}

fn me(token: &str) -> Result<User> {
    let (status, body, _) = send("GET", "/v2/me", Some(token), "pc", true, Body::None)?;
    if status != 200 {
        bail!(describe_error(status, &body));
    }
    let me: Envelope<Option<RawMe>> =
        serde_json::from_slice(&body).context("read the warframe.market profile")?;
    let me = me
        .data
        .ok_or_else(|| anyhow!("warframe.market refused the token. Sign in again"))?;
    Ok(User {
        ingame_name: me.ingame_name.or(me.slug).unwrap_or_else(|| "?".into()),
        id: me.id,
        platform: me
            .platform
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "pc".into()),
        crossplay: me.crossplay.unwrap_or(true),
    })
}

/// Fetches the account's orders directly using a raw token, so startup can
/// overlap `/v2/orders/my` with `/v2/me`.
pub fn my_orders_with_token(token: &str) -> Result<Vec<MyOrder>> {
    let token = bare_token(token);
    if token.is_empty() {
        bail!("The token is empty");
    }
    let (status, bytes, _) = send("GET", "/v2/orders/my", Some(token), "pc", true, Body::None)?;
    if status != 200 {
        bail!(describe_error(status, &bytes));
    }
    let v: Envelope<Vec<RawOrder>> =
        serde_json::from_slice(&bytes).context("read your warframe.market orders")?;
    Ok(v.data.into_iter().map(RawOrder::into_order).collect())
}

impl Session {
    /// Signs in with email and password and saves the token.
    pub fn sign_in(email: &str, password: &str) -> Result<Self> {
        pace();
        let body = serde_json::json!({
            "email": email.trim(),
            "password": password,
            "auth_type": "header",
            "device_id": "inframe",
        });
        let mut resp = agent()
            .post(format!("{API}/v1/auth/signin"))
            .header("Authorization", "JWT")
            .header("Platform", "pc")
            .header("Language", "en")
            .header("Content-Type", "application/json")
            .send(&serde_json::to_vec(&body)?[..])
            .context("reach warframe.market")?;
        let status = resp.status().as_u16();
        let header = resp
            .headers()
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .map(|s| bare_token(s).to_owned());
        let bytes = resp.body_mut().read_to_vec()?;
        if status != 200 {
            bail!(describe_error(status, &bytes));
        }
        let token = header
            .filter(|t| t.len() > 20)
            .context("warframe.market signed in but sent no token")?;
        Self::with_token(&token)
    }

    /// Checks a token, saved or pasted from the site's `JWT` cookie, and
    /// saves it.
    pub fn with_token(token: &str) -> Result<Self> {
        let token = bare_token(token);
        if token.is_empty() {
            bail!("The token is empty");
        }
        let user = me(token)?;
        save_token(token)?;
        Ok(Self {
            token: Mutex::new(token.to_owned()),
            user,
        })
    }

    fn token(&self) -> String {
        self.token.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// An authenticated request. Fails on any status but 200.
    fn call(&self, method: &str, path: &str, body: Option<&[u8]>) -> Result<Vec<u8>> {
        let token = self.token();
        let body = body.map_or(Body::None, Body::Bytes);
        let (status, bytes, renewed) = send(
            method,
            path,
            Some(&token),
            &self.user.platform,
            self.user.crossplay,
            body,
        )?;
        if let Some(t) = renewed {
            let mut guard = self.token.lock().unwrap_or_else(|e| e.into_inner());
            if *guard != t {
                *guard = t.clone();
                let _ = save_token(&t);
            }
        }
        if status != 200 {
            bail!(describe_error(status, &bytes));
        }
        Ok(bytes)
    }

    pub fn my_orders(&self) -> Result<Vec<MyOrder>> {
        let bytes = self.call("GET", "/v2/orders/my", None)?;
        let v: Envelope<Vec<RawOrder>> =
            serde_json::from_slice(&bytes).context("read your warframe.market orders")?;
        Ok(v.data.into_iter().map(RawOrder::into_order).collect())
    }

    pub fn create(&self, item: &ItemInfo, draft: &Draft) -> Result<MyOrder> {
        let body = serde_json::to_vec(&order_body(item, draft)?)?;
        let bytes = self.call("POST", "/v2/order", Some(&body))?;
        let v: Envelope<RawOrder> = serde_json::from_slice(&bytes).context("read the new order")?;
        Ok(v.data.into_order())
    }

    pub fn update(&self, id: &str, patch: &Patch) -> Result<MyOrder> {
        let body = serde_json::to_vec(patch)?;
        let bytes = self.call("PATCH", &format!("/v2/order/{id}"), Some(&body))?;
        let v: Envelope<RawOrder> =
            serde_json::from_slice(&bytes).context("read the updated order")?;
        Ok(v.data.into_order())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.call("DELETE", &format!("/v2/order/{id}"), None)?;
        Ok(())
    }
}

/// One of the account's orders.
#[derive(Clone, Debug)]
pub struct MyOrder {
    pub id: String,
    pub item_id: String,
    pub sell: bool,
    pub platinum: u64,
    pub quantity: u64,
    pub rank: Option<u64>,
    pub subtype: Option<String>,
    pub visible: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOrder {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    platinum: u64,
    quantity: u64,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    visible: bool,
    item_id: String,
}

impl RawOrder {
    fn into_order(self) -> MyOrder {
        MyOrder {
            id: self.id,
            item_id: self.item_id,
            sell: self.kind == "sell",
            platinum: self.platinum,
            quantity: self.quantity,
            rank: self.rank,
            subtype: self.subtype,
            visible: self.visible,
        }
    }
}

/// An order to create.
#[derive(Clone, Debug)]
pub struct Draft {
    /// A sell order, or a buy order when false.
    pub sell: bool,
    pub slug: String,
    pub platinum: u64,
    pub quantity: u64,
    pub rank: Option<u64>,
    pub subtype: Option<String>,
}

/// Fields to change on an order. Fields left `None` keep their value.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Patch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platinum: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
}

/// The body of `POST /v2/order`. The API requires `rank` for rankable
/// items and refuses it for the rest, requires `subtype` for items with
/// subtypes, and requires `perTrade` for bulk tradable items only.
fn order_body(item: &ItemInfo, d: &Draft) -> Result<Value> {
    if item.has_stars {
        bail!("Ayatan sculptures need their installed stars; list them on the website");
    }
    if d.platinum == 0 || d.quantity == 0 {
        bail!("Price and quantity must be at least 1");
    }
    let mut body = serde_json::json!({
        "itemId": item.id,
        "type": if d.sell { "sell" } else { "buy" },
        "platinum": d.platinum,
        "quantity": d.quantity,
        "visible": true,
    });
    if let Some(max) = item.max_rank {
        body["rank"] = d.rank.unwrap_or(0).min(max).into();
    }
    if let Some(first) = item.subtypes.first() {
        let sub = d
            .subtype
            .as_ref()
            .filter(|s| item.subtypes.contains(s))
            .unwrap_or(first);
        body["subtype"] = sub.clone().into();
    }
    if item.bulk_tradable {
        body["perTrade"] = 1.into();
    }
    Ok(body)
}

/// What the order endpoints need to know about an item.
#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub max_rank: Option<u64>,
    pub subtypes: Vec<String>,
    pub bulk_tradable: bool,
    pub has_stars: bool,
}

/// warframe.market's items by id and by slug, read from the item list the
/// price loader keeps in the cache.
#[derive(Default)]
pub struct ItemIndex {
    by_id: AHashMap<String, ItemInfo>,
    id_by_slug: AHashMap<String, String>,
    id_by_name: AHashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
    id: String,
    slug: String,
    #[serde(default)]
    max_rank: Option<u64>,
    #[serde(default)]
    subtypes: Vec<String>,
    #[serde(default)]
    bulk_tradable: bool,
    #[serde(default)]
    max_amber_stars: Option<u64>,
    #[serde(default)]
    max_cyan_stars: Option<u64>,
    #[serde(default)]
    i18n: Option<RawI18n>,
}

#[derive(Deserialize)]
struct RawI18n {
    #[serde(default)]
    en: Option<RawEn>,
}

#[derive(Deserialize)]
struct RawEn {
    #[serde(default)]
    name: Option<String>,
}

impl ItemIndex {
    fn bin_cache_path() -> PathBuf {
        market::cache_dir().join("wfm_items.bin")
    }

    fn header(fp: u64) -> [u8; 16] {
        let mut h = [0u8; 16];
        h[0..4].copy_from_slice(WFM_ITEMS_MAGIC);
        h[4..8].copy_from_slice(&WFM_ITEMS_VERSION.to_le_bytes());
        h[8..16].copy_from_slice(&fp.to_le_bytes());
        h
    }

    fn load_bin(fp: u64) -> Option<Self> {
        let head = Self::header(fp);
        let bytes = bincache::read_if_header(&Self::bin_cache_path(), &head)?;
        let mut r = bincache::Reader::new(&bytes);
        r.take(16)?;
        let n = r.len()?;
        let mut by_id = AHashMap::with_capacity(n);
        let mut id_by_slug = AHashMap::with_capacity(n);
        let mut id_by_name = AHashMap::with_capacity(n);
        for _ in 0..n {
            let id = r.string()?;
            let slug = r.string()?;
            let name = r.string()?;
            let max_rank = r.opt_u64()?;
            let n_sub = r.len()?;
            let mut subtypes = Vec::with_capacity(n_sub);
            for _ in 0..n_sub {
                subtypes.push(r.string()?);
            }
            let bulk_tradable = r.bool()?;
            let has_stars = r.bool()?;
            id_by_slug.insert(slug.clone(), id.clone());
            id_by_name.insert(name.to_lowercase(), id.clone());
            by_id.insert(
                id.clone(),
                ItemInfo {
                    id,
                    slug,
                    name,
                    max_rank,
                    subtypes,
                    bulk_tradable,
                    has_stars,
                },
            );
        }
        r.is_eof().then_some(Self {
            by_id,
            id_by_slug,
            id_by_name,
        })
    }

    fn save_bin(&self, fp: u64) {
        let mut w = bincache::Writer::with_capacity(self.by_id.len() * 80 + 32);
        for &b in &Self::header(fp) {
            w.u8(b);
        }
        w.len(self.by_id.len());
        for it in self.by_id.values() {
            w.str(&it.id);
            w.str(&it.slug);
            w.str(&it.name);
            w.opt_u64(it.max_rank);
            w.len(it.subtypes.len());
            for s in &it.subtypes {
                w.str(s);
            }
            w.bool(it.bulk_tradable);
            w.bool(it.has_stars);
        }
        bincache::write_atomic(&Self::bin_cache_path(), &w.into_bytes());
    }

    pub fn load() -> Result<Self> {
        let path = market::cache_dir().join("items.json");
        if path.exists() {
            let fp = bincache::fingerprint(std::slice::from_ref(&path));
            if let Some(cached) = Self::load_bin(fp) {
                return Ok(cached);
            }
        }
        let bytes = market::read_items_bytes(false, false)?;
        let v: Envelope<Vec<RawItem>> =
            serde_json::from_slice(&bytes).context("parse warframe.market items.json")?;
        let mut by_id = AHashMap::with_capacity(v.data.len());
        let mut id_by_slug = AHashMap::with_capacity(v.data.len());
        let mut id_by_name = AHashMap::with_capacity(v.data.len());
        for it in v.data {
            let name = it
                .i18n
                .and_then(|l| l.en)
                .and_then(|e| e.name)
                .unwrap_or_else(|| it.slug.clone());
            id_by_slug.insert(it.slug.clone(), it.id.clone());
            id_by_name.insert(name.to_lowercase(), it.id.clone());
            by_id.insert(
                it.id.clone(),
                ItemInfo {
                    id: it.id,
                    slug: it.slug,
                    name,
                    max_rank: it.max_rank,
                    subtypes: it.subtypes,
                    bulk_tradable: it.bulk_tradable,
                    has_stars: it.max_amber_stars.is_some() || it.max_cyan_stars.is_some(),
                },
            );
        }
        let index = Self {
            by_id,
            id_by_slug,
            id_by_name,
        };
        let fp = bincache::fingerprint(std::slice::from_ref(&path));
        index.save_bin(fp);
        Ok(index)
    }

    pub fn by_id(&self, id: &str) -> Option<&ItemInfo> {
        self.by_id.get(id)
    }

    pub fn by_slug(&self, slug: &str) -> Option<&ItemInfo> {
        self.id_by_slug.get(slug).and_then(|id| self.by_id.get(id))
    }

    /// Case-insensitive English item name lookup. Expects a lowercased name.
    pub fn by_name(&self, lower_name: &str) -> Option<&ItemInfo> {
        self.id_by_name
            .get(lower_name)
            .and_then(|id| self.by_id.get(id))
    }

    pub fn all(&self) -> impl Iterator<Item = &ItemInfo> {
        self.by_id.values()
    }

    #[cfg(test)]
    pub fn from_items(items: Vec<ItemInfo>) -> Self {
        let mut by_id = AHashMap::with_capacity(items.len());
        let mut id_by_slug = AHashMap::with_capacity(items.len());
        let mut id_by_name = AHashMap::with_capacity(items.len());
        for it in items {
            id_by_slug.insert(it.slug.clone(), it.id.clone());
            id_by_name.insert(it.name.to_lowercase(), it.id.clone());
            by_id.insert(it.id.clone(), it);
        }
        Self {
            by_id,
            id_by_slug,
            id_by_name,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTopResp {
    #[serde(default)]
    data: RawTopData,
}

#[derive(Deserialize, Default)]
struct RawTopData {
    #[serde(default)]
    sell: Vec<RawTopOrder>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTopOrder {
    platinum: u64,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    visible: Option<bool>,
    user: RawTopUser,
}

#[derive(Deserialize)]
struct RawTopUser {
    id: String,
    #[serde(default)]
    status: String,
}

/// Streaming zero-allocation parser for `GET /v2/orders/item/{slug}` that
/// finds the minimum platinum among matching in-game sell orders without
/// allocating a `Vec` or per-order `String`s.
fn cheapest_streaming(
    body: &[u8],
    rank: Option<u64>,
    subtype: Option<&str>,
    me: &str,
) -> Result<Option<u64>> {
    struct UserInfo<'de> {
        id: Option<Cow<'de, str>>,
        ingame: bool,
    }
    struct UserVisitor;
    impl<'de> Visitor<'de> for UserVisitor {
        type Value = UserInfo<'de>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("order user")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut id = None;
            let mut ingame = false;
            while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                match k.as_ref() {
                    "id" => id = map.next_value::<Option<Cow<'de, str>>>()?,
                    "status" => {
                        if let Some(s) = map.next_value::<Option<Cow<'de, str>>>()? {
                            ingame = matches!(s.as_ref(), "ingame" | "in_game");
                        }
                    }
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok(UserInfo { id, ingame })
        }
    }
    struct UserSeed;
    impl<'de> serde::de::DeserializeSeed<'de> for UserSeed {
        type Value = UserInfo<'de>;
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<Self::Value, D::Error> {
            deserializer.deserialize_map(UserVisitor)
        }
    }

    struct OrderSeed<'a> {
        rank: Option<u64>,
        subtype: Option<&'a str>,
        me: &'a str,
        best: &'a mut Option<u64>,
    }
    impl<'de> serde::de::DeserializeSeed<'de> for &mut OrderSeed<'_> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<(), D::Error> {
            struct OrderVisitor<'a, 'b>(&'a mut OrderSeed<'b>);
            impl<'de> Visitor<'de> for OrderVisitor<'_, '_> {
                type Value = ();
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("an order object")
                }
                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> std::result::Result<(), A::Error> {
                    let mut is_sell = false;
                    let mut platinum: Option<u64> = None;
                    let mut rank: Option<u64> = None;
                    let mut subtype: Option<Cow<'de, str>> = None;
                    let mut visible = true;
                    let mut user = UserInfo {
                        id: None,
                        ingame: false,
                    };
                    while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                        match k.as_ref() {
                            "type" => {
                                if let Some(t) = map.next_value::<Option<Cow<'de, str>>>()? {
                                    is_sell = t == "sell";
                                }
                            }
                            "platinum" => platinum = map.next_value::<Option<u64>>()?,
                            "rank" => rank = map.next_value::<Option<u64>>()?,
                            "subtype" => subtype = map.next_value::<Option<Cow<'de, str>>>()?,
                            "visible" => {
                                visible = map.next_value::<Option<bool>>()?.unwrap_or(true);
                            }
                            "user" => user = map.next_value_seed(UserSeed)?,
                            _ => {
                                map.next_value::<IgnoredAny>()?;
                            }
                        }
                    }
                    if is_sell
                        && visible
                        && user.ingame
                        && user.id.as_deref().is_some_and(|id| id != self.0.me)
                        && self.0.rank.is_none_or(|r| rank.unwrap_or(0) == r)
                        && self.0.subtype.is_none_or(|s| subtype.as_deref() == Some(s))
                        && let Some(p) = platinum
                    {
                        *self.0.best = Some(self.0.best.map_or(p, |b| b.min(p)));
                    }
                    Ok(())
                }
            }
            deserializer.deserialize_map(OrderVisitor(self))
        }
    }

    struct OrdersSeqSeed<'a> {
        rank: Option<u64>,
        subtype: Option<&'a str>,
        me: &'a str,
        best: &'a mut Option<u64>,
    }
    impl<'de> serde::de::DeserializeSeed<'de> for OrdersSeqSeed<'_> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<(), D::Error> {
            struct SeqV<'a>(OrdersSeqSeed<'a>);
            impl<'de> Visitor<'de> for SeqV<'_> {
                type Value = ();
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("list of orders")
                }
                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<(), A::Error> {
                    let mut seed = OrderSeed {
                        rank: self.0.rank,
                        subtype: self.0.subtype,
                        me: self.0.me,
                        best: self.0.best,
                    };
                    while seq.next_element_seed(&mut seed)?.is_some() {}
                    Ok(())
                }
            }
            deserializer.deserialize_seq(SeqV(self))
        }
    }

    struct RootVisitor<'a> {
        rank: Option<u64>,
        subtype: Option<&'a str>,
        me: &'a str,
    }
    impl<'de> Visitor<'de> for RootVisitor<'_> {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("orders envelope")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut best = None;
            while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                if k == "data" {
                    map.next_value_seed(OrdersSeqSeed {
                        rank: self.rank,
                        subtype: self.subtype,
                        me: self.me,
                        best: &mut best,
                    })?;
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(best)
        }
    }

    let mut de = serde_json::Deserializer::from_slice(body);
    serde::Deserializer::deserialize_map(&mut de, RootVisitor { rank, subtype, me })
        .context("read the item's orders")
}

/// The cheapest sell order of an item from a player in game now, leaving
/// out the player `me`. `rank` and `subtype` must match when given.
pub fn lowest_in_game(
    slug: &str,
    rank: Option<u64>,
    subtype: Option<&str>,
    me: &str,
    platform: &str,
    crossplay: bool,
) -> Result<Option<u64>> {
    // Query `/top` first (~2 KB, max 5 sell orders) instead of downloading all
    // hundreds/thousands of offline + buy orders from `/v2/orders/item/{slug}`.
    let mut top_path = format!("/v2/orders/item/{slug}/top");
    let mut sep = '?';
    if let Some(r) = rank {
        use std::fmt::Write;
        let _ = write!(top_path, "{sep}rank={r}");
        sep = '&';
    }
    if let Some(s) = subtype {
        use std::fmt::Write;
        let _ = write!(top_path, "{sep}subtype={s}");
    }
    let (status, body, _) = send("GET", &top_path, None, platform, crossplay, Body::None)?;
    if status != 200 {
        bail!(describe_error(status, &body));
    }
    let top: RawTopResp = serde_json::from_slice(&body).context("read the item's top orders")?;
    let from_top = top
        .data
        .sell
        .iter()
        .filter(|o| {
            o.visible != Some(false)
                && matches!(o.user.status.as_str(), "ingame" | "in_game")
                && o.user.id != me
                && rank.is_none_or(|r| o.rank.unwrap_or(0) == r)
                && subtype.is_none_or(|s| o.subtype.as_deref() == Some(s))
        })
        .map(|o| o.platinum)
        .min();
    if from_top.is_some() || top.data.sell.len() < 5 {
        return Ok(from_top);
    }

    // Rare fallback: all 5 cheapest online/ingame orders were `online`-only or `me`.
    let (status, body, _) = send(
        "GET",
        &format!("/v2/orders/item/{slug}"),
        None,
        platform,
        crossplay,
        Body::None,
    )?;
    if status != 200 {
        bail!(describe_error(status, &body));
    }
    cheapest_streaming(&body, rank, subtype, me)
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItemOrder {
    #[serde(rename = "type")]
    kind: String,
    platinum: u64,
    #[serde(default)]
    rank: Option<u64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    visible: Option<bool>,
    user: RawOrderUser,
}

#[cfg(test)]
#[derive(Deserialize)]
struct RawOrderUser {
    id: String,
    #[serde(default)]
    status: String,
}

#[cfg(test)]
fn cheapest(orders: &[RawItemOrder], rank: Option<u64>, subtype: Option<&str>, me: &str) -> Option<u64> {
    orders
        .iter()
        .filter(|o| {
            o.kind == "sell"
                && o.visible != Some(false)
                && matches!(o.user.status.as_str(), "ingame" | "in_game")
                && o.user.id != me
                && rank.is_none_or(|r| o.rank.unwrap_or(0) == r)
                && subtype.is_none_or(|s| o.subtype.as_deref() == Some(s))
        })
        .map(|o| o.platinum)
        .min()
}

/// One platinum under the cheapest in-game seller, at least 1.
pub fn undercut(lowest: u64) -> u64 {
    lowest.saturating_sub(1).max(1)
}

/// One platinum over the highest in-game buyer.
pub fn outbid(highest: u64) -> u64 {
    highest.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(kind: &str, plat: u64, status: &str, user: &str, rank: Option<u64>) -> RawItemOrder {
        RawItemOrder {
            kind: kind.into(),
            platinum: plat,
            rank,
            subtype: None,
            visible: Some(true),
            user: RawOrderUser {
                id: user.into(),
                status: status.into(),
            },
        }
    }

    #[test]
    fn cheapest_in_game_seller_leaves_out_me_offline_and_buyers() {
        let orders = [
            order("sell", 40, "offline", "a", None),
            order("sell", 45, "online", "b", None),
            order("buy", 70, "ingame", "c", None),
            order("sell", 50, "ingame", "me", None),
            order("sell", 55, "ingame", "d", None),
            order("sell", 60, "ingame", "e", None),
        ];
        assert_eq!(cheapest(&orders, None, None, "me"), Some(55));
        assert_eq!(cheapest(&orders[..4], None, None, "me"), None);
        assert_eq!(undercut(55), 54);
        assert_eq!(undercut(1), 1);
    }

    #[test]
    fn cheapest_matches_rank() {
        let orders = [
            order("sell", 10, "ingame", "a", Some(0)),
            order("sell", 90, "ingame", "b", Some(5)),
        ];
        assert_eq!(cheapest(&orders, Some(5), None, "me"), Some(90));
        assert_eq!(cheapest(&orders, Some(0), None, "me"), Some(10));
    }

    #[test]
    fn order_body_follows_item_rules() {
        let set = ItemInfo {
            id: "x".into(),
            slug: "mesa_prime_set".into(),
            name: "Mesa Prime Set".into(),
            max_rank: None,
            subtypes: vec![],
            bulk_tradable: false,
            has_stars: false,
        };
        let d = Draft {
            sell: true,
            slug: set.slug.clone(),
            platinum: 99,
            quantity: 2,
            rank: Some(3),
            subtype: None,
        };
        let b = order_body(&set, &d).unwrap();
        assert_eq!(b["itemId"], "x");
        assert_eq!(b["type"], "sell");
        assert!(b.get("rank").is_none() && b.get("perTrade").is_none());
        let b = order_body(&set, &Draft { sell: false, ..d.clone() }).unwrap();
        assert_eq!(b["type"], "buy");

        let arcane = ItemInfo {
            max_rank: Some(5),
            bulk_tradable: true,
            ..set.clone()
        };
        let b = order_body(&arcane, &d).unwrap();
        assert_eq!(b["rank"], 3);
        assert_eq!(b["perTrade"], 1);

        let relic = ItemInfo {
            subtypes: vec!["intact".into(), "radiant".into()],
            ..set.clone()
        };
        let b = order_body(&relic, &Draft { subtype: Some("radiant".into()), ..d.clone() }).unwrap();
        assert_eq!(b["subtype"], "radiant");
        let b = order_body(&relic, &d).unwrap();
        assert_eq!(b["subtype"], "intact");
    }

    #[test]
    fn tokens_lose_their_prefix() {
        assert_eq!(bare_token("JWT abc"), "abc");
        assert_eq!(bare_token(" Bearer abc "), "abc");
        assert_eq!(bare_token("JWT=abc"), "abc");
        assert_eq!(bare_token("abc"), "abc");
    }

    #[test]
    fn cheapest_streaming_matches_filters() {
        let json = br#"{
            "data": [
                {"type": "sell", "platinum": 40, "visible": true, "user": {"id": "a", "status": "offline"}},
                {"type": "sell", "platinum": 45, "visible": true, "user": {"id": "b", "status": "online"}},
                {"type": "buy", "platinum": 30, "visible": true, "user": {"id": "c", "status": "ingame"}},
                {"type": "sell", "platinum": 50, "visible": true, "user": {"id": "me", "status": "ingame"}},
                {"type": "sell", "platinum": 52, "visible": false, "user": {"id": "h", "status": "ingame"}},
                {"type": "sell", "platinum": 55, "rank": 5, "visible": true, "user": {"id": "d", "status": "ingame"}},
                {"type": "sell", "platinum": 60, "rank": 0, "visible": true, "user": {"id": "e", "status": "in_game"}}
            ]
        }"#;
        assert_eq!(cheapest_streaming(json, None, None, "me").unwrap(), Some(55));
        assert_eq!(cheapest_streaming(json, Some(0), None, "me").unwrap(), Some(60));
        assert_eq!(cheapest_streaming(json, Some(5), None, "me").unwrap(), Some(55));
        assert_eq!(cheapest_streaming(json, Some(10), None, "me").unwrap(), None);
    }
    #[test]
    fn pacer_allows_burst_and_throttles_fourth() {
        let mut p = Pacer::new();
        let t0 = Instant::now();
        assert_eq!(p.reserve(t0), Duration::ZERO);
        assert_eq!(p.reserve(t0 + Duration::from_millis(10)), Duration::ZERO);
        assert_eq!(p.reserve(t0 + Duration::from_millis(20)), Duration::ZERO);
        // Fourth request must wait until WINDOW after the first.
        let w4 = p.reserve(t0 + Duration::from_millis(30));
        assert_eq!(w4, WINDOW - Duration::from_millis(30));
        // Backoff pushes subsequent slots past the deadline.
        p.backoff(t0 + Duration::from_millis(30), Duration::from_secs(2));
        let w5 = p.reserve(t0 + Duration::from_millis(30));
        assert!(w5 >= Duration::from_secs(2));
    }

    #[test]
    fn raw_me_parses_platform_and_crossplay() {
        let json = br#"{"data":{"id":"u1","ingameName":"Tenno","platform":"ps4","crossplay":false}}"#;
        let v: Envelope<RawMe> = serde_json::from_slice(json).unwrap();
        assert_eq!(v.data.platform.as_deref(), Some("ps4"));
        assert_eq!(v.data.crossplay, Some(false));

        let minimal = br#"{"data":{"id":"u2","slug":"tenno"}}"#;
        let v: Envelope<RawMe> = serde_json::from_slice(minimal).unwrap();
        assert_eq!(v.data.platform, None);
        assert_eq!(v.data.crossplay, None);
    }
}

#[cfg(test)]
mod live {
    #[test]
    #[ignore = "calls warframe.market"]
    fn quotes_a_set_and_finds_its_item() {
        let index = super::ItemIndex::load().unwrap();
        let set = index.by_slug("mesa_prime_set").unwrap();
        assert_eq!(set.name, "Mesa Prime Set");
        assert!(set.max_rank.is_none() && set.subtypes.is_empty());
        let lowest = super::lowest_in_game("mesa_prime_set", None, None, "", "pc", true).unwrap();
        println!("cheapest Mesa Prime Set in game: {lowest:?}");
        assert!(lowest.is_some());
        let arcane = index.by_slug("arcane_energize").unwrap();
        let lowest =
            super::lowest_in_game("arcane_energize", arcane.max_rank, None, "", "pc", true)
                .unwrap();
        println!("cheapest max rank Arcane Energize in game: {lowest:?}");
    }

    #[test]
    #[ignore = "calls warframe.market"]
    fn sign_in_reports_unknown_email() {
        let Err(e) = super::Session::sign_in("nobody@example.com", "not-a-password") else {
            panic!("signed in with a made-up account");
        };
        assert_eq!(format!("{e:#}"), "No warframe.market account has that email");
    }

    #[test]
    #[ignore = "calls warframe.market"]
    fn bad_token_is_refused() {
        let Err(e) = super::me("not-a-token") else {
            panic!("accepted a made-up token");
        };
        println!("{e:#}");
    }
}
