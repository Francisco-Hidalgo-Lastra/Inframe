//! Downloads the inventory and keeps the last copy on disk.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::bincache;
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
                if status == 200 {
                    let body = resp
                        .body_mut()
                        .with_config()
                        .limit(64 << 20)
                        .read_to_vec()?;
                    if body.first() == Some(&b'{') {
                        return Ok(body);
                    }
                    // The server answered 200 with a non-JSON rejection (stale session);
                    // failing over to mobile.warframe.com won't authorise the same nonce.
                    return Err(anyhow::anyhow!("{host} rejected the session"));
                }
                last_err = Some(anyhow::anyhow!("{host} answered {status}"));
                // Only fail over on 5xx server errors; 4xx rejections apply to both hosts.
                if (400..500).contains(&status) {
                    break;
                }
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
    pub fn fetch_bytes(&mut self) -> Result<Vec<u8>> {
        let pid = memory::find_game_pid().context("Warframe is not running")?;

        if let Some((cached_pid, creds)) = &self.cached
            && *cached_pid == pid
            && let Ok(body) = request(&self.agent, creds)
        {
            save_bytes(&body)?;
            return Ok(body);
        }
        self.cached = None;

        let candidates = memory::scan(pid)?;
        let mut last_err = None;
        for creds in candidates {
            match request(&self.agent, &creds) {
                Ok(body) => {
                    self.cached = Some((pid, creds));
                    save_bytes(&body)?;
                    return Ok(body);
                }
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => Err(e.context("the game servers rejected every session found in memory")),
            None => bail!("no session found in game memory"),
        }
    }

    /// Fetches the inventory from the game servers as parsed JSON.
    pub fn fetch(&mut self) -> Result<Value> {
        let body = self.fetch_bytes()?;
        serde_json::from_slice(&body).context("inventory is not valid JSON")
    }
}

fn save_bytes(body: &[u8]) -> Result<()> {
    // Validate JSON syntax before overwriting the saved copy on disk.
    serde_json::from_slice::<serde::de::IgnoredAny>(body).context("inventory is not valid JSON")?;
    let path = saved_inventory_path();
    bincache::write_atomic(&path, body);
    Ok(())
}

pub fn load_saved_bytes() -> Result<Vec<u8>> {
    let path = saved_inventory_path();
    std::fs::read(&path).with_context(|| format!("read {}", path.display()))
}
