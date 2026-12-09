//! Downloads the inventory and keeps the last copy on disk.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::memory::{self, Credentials};

const HOSTS: &[&str] = &["https://api.warframe.com", "https://mobile.warframe.com"];

pub fn saved_inventory_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("inframe")
        .join("inventory.json")
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        // The server answers errors with a status code and a short body; read it ourselves.
        .http_status_as_error(false)
        .build()
        .into()
}

fn request(agent: &ureq::Agent, creds: &Credentials) -> Result<Vec<u8>> {
    let mut last_err = None;
    for host in HOSTS {
        let url = format!("{host}/api/inventory.php{}", creds.query());
        match agent.get(&url).call() {
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                let body = resp
                    .body_mut()
                    .with_config()
                    .limit(64 << 20)
                    .read_to_vec()?;
                if status == 200 && body.first() == Some(&b'{') {
                    return Ok(body);
                }
                last_err = Some(anyhow::anyhow!("{host} answered {status}"));
            }
            Err(e) => last_err = Some(e.into()),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no host answered")))
}

pub struct Fetcher {
    agent: ureq::Agent,
    /// Kept for the lifetime of the game process so a refresh skips the memory scan.
    cached: Option<(u32, Credentials)>,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self {
            agent: agent(),
            cached: None,
        }
    }
}

impl Fetcher {
    /// Fetches the inventory from the game servers and saves it to disk.
    pub fn fetch(&mut self) -> Result<Value> {
        let pid = memory::find_game_pid().context("Warframe is not running")?;

        if let Some((cached_pid, creds)) = &self.cached
            && *cached_pid == pid
            && let Ok(body) = request(&self.agent, creds)
        {
            return save(&body);
        }
        self.cached = None;

        let candidates = memory::scan(pid)?;
        let mut last_err = None;
        for creds in candidates {
            match request(&self.agent, &creds) {
                Ok(body) => {
                    self.cached = Some((pid, creds));
                    return save(&body);
                }
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => Err(e.context("the game servers rejected every session found in memory")),
            None => bail!("no session found in game memory"),
        }
    }
}

fn save(body: &[u8]) -> Result<Value> {
    let json: Value = serde_json::from_slice(body).context("inventory is not valid JSON")?;
    let path = saved_inventory_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(json)
}

pub fn load_saved() -> Result<Value> {
    let path = saved_inventory_path();
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}
