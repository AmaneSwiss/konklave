//! What the human entered for the custom endpoints: the address and the key, per template.
//!
//! This is the only place where Konklave stores keys: a file of its own that only the human can read, never the
//! database. The window learns that a key is stored, but not which one.

use anyhow::Result;
use konklave_adapters::write_private;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const FILE: &str = "endpoints.json";

/// One template, the way the human last used it.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Endpoint {
    pub address: String,
    /// Address → key. A key is only ever sent to the address it was entered for.
    #[serde(default)]
    keys: BTreeMap<String, String>,
}

impl Endpoint {
    pub fn has_key(&self) -> bool {
        self.keys.contains_key(plain(&self.address))
    }

    /// Is there anything to reset, compared with the `default` address without a key?
    pub fn differs_from(&self, default: &str) -> bool {
        self.address != default || !self.keys.is_empty()
    }
}

/// Applies to all rooms. Another Konklave may change the file too, so nothing is remembered here.
pub struct Endpoints {
    dir: PathBuf,
}

/// The same address with or without a slash at the end.
fn plain(address: &str) -> &str {
    address.trim_end_matches('/')
}

impl Endpoints {
    pub fn new(dir: PathBuf) -> Self {
        Endpoints { dir }
    }

    /// Everything stored, by the id of the template.
    pub fn all(&self) -> BTreeMap<String, Endpoint> {
        let Ok(text) = fs::read(self.dir.join(FILE)) else { return BTreeMap::new() };
        // The error of the parser could quote a key.
        serde_json::from_slice(&text).inspect_err(|_| tracing::warn!("{FILE} unreadable")).unwrap_or_default()
    }

    pub fn key(&self, id: &str, address: &str) -> Option<String> {
        self.all().get(id)?.keys.get(plain(address)).cloned()
    }

    /// Without a `key`, the one already stored for this address stays.
    pub fn remember(&self, id: &str, address: &str, key: Option<&str>) -> Result<()> {
        let mut all = self.all();
        let endpoint = all.entry(id.to_owned()).or_default();
        endpoint.address = address.to_owned();
        if let Some(key) = key {
            endpoint.keys.insert(plain(address).to_owned(), key.to_owned());
        }
        self.save(&all)
    }

    /// Removes the address and every key that was entered for this template.
    pub fn forget(&self, id: &str) -> Result<()> {
        let mut all = self.all();
        if all.remove(id).is_none() {
            return Ok(());
        }
        self.save(&all)
    }

    fn save(&self, all: &BTreeMap<String, Endpoint>) -> Result<()> {
        // In one step, so that a crash leaves either the old or the new content.
        let new =
            write_private(&self.dir, &format!("{FILE}.{}", std::process::id()), &serde_json::to_string(all)?)?;
        Ok(fs::rename(new, self.dir.join(FILE))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_belongs_to_its_address_and_disappears_with_the_template() {
        let dir = std::env::temp_dir().join(format!("konklave-endpoints-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let endpoints = Endpoints::new(dir.clone());
        endpoints.remember("custom", "http://one/v1", Some("key-one")).unwrap();
        assert!(endpoints.all()["custom"].has_key());
        endpoints.remember("custom", "http://two/v1", None).unwrap();
        assert!(!endpoints.all()["custom"].has_key());
        assert_eq!(endpoints.key("custom", "http://two/v1"), None, "never sent to another address");
        assert_eq!(endpoints.key("other", "http://one/v1"), None);
        // A model that was added before still uses the first address.
        assert_eq!(endpoints.key("custom", "http://one/v1/").as_deref(), Some("key-one"));

        endpoints.remember("strata", "http://s/v1", Some("key-s")).unwrap();
        endpoints.forget("custom").unwrap();
        let text = fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!text.contains("key-one") && text.contains("key-s"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
