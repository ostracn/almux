//! Trust store: SHA-256 hashes of flow files the user approved.
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 10000;

/// Lowercase hex SHA-256 of the UTF-8 bytes.
pub fn content_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn valid(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub struct TrustStore {
    path: PathBuf,
    approved: BTreeSet<String>,
}

impl TrustStore {
    /// Missing or corrupt file gives an empty store.
    pub fn load(path: &Path) -> TrustStore {
        let approved = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
            .map(|v| {
                v.into_iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .filter(|h| valid(h))
                    .take(MAX_ENTRIES)
                    .collect()
            })
            .unwrap_or_default();
        TrustStore {
            path: path.to_path_buf(),
            approved,
        }
    }

    pub fn is_approved(&self, hash: &str) -> bool {
        self.approved.contains(hash)
    }

    pub fn len(&self) -> usize {
        self.approved.len()
    }

    pub fn is_empty(&self) -> bool {
        self.approved.is_empty()
    }

    pub fn approve(&mut self, hash: &str) -> Result<(), String> {
        if !valid(hash) {
            return Err("invalid hash".to_string());
        }
        if self.approved.contains(hash) {
            return Ok(());
        }
        if self.approved.len() >= MAX_ENTRIES {
            return Err("trust store full".to_string());
        }
        let mut next = self.approved.clone();
        next.insert(hash.to_string());
        self.write(&next)?;
        self.approved = next;
        Ok(())
    }

    fn write(&self, set: &BTreeSet<String>) -> Result<(), String> {
        let dir = match self.path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(set).map_err(|e| e.to_string())?;
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".tmp");
        let tmp = dir.join(name);
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn known_vector() {
        assert_eq!(content_hash("abc"), ABC);
    }

    #[test]
    fn approve_then_reload() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.json");
        let mut s = TrustStore::load(&p);
        assert!(s.is_empty());
        s.approve(&content_hash("abc")).unwrap();
        let r = TrustStore::load(&p);
        assert!(r.is_approved(ABC));
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn edited_content_not_approved() {
        let d = tempfile::tempdir().unwrap();
        let mut s = TrustStore::load(&d.path().join("t.json"));
        s.approve(&content_hash("abc")).unwrap();
        assert!(!s.is_approved(&content_hash("abd")));
    }

    #[test]
    fn corrupt_loads_empty() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.json");
        std::fs::write(&p, "{not json").unwrap();
        assert_eq!(TrustStore::load(&p).len(), 0);
        assert_eq!(TrustStore::load(&d.path().join("missing")).len(), 0);
    }

    #[test]
    fn invalid_entries_dropped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.json");
        let upper = ABC.to_uppercase();
        std::fs::write(&p, format!("[\"{ABC}\",\"short\",\"{upper}\",5]")).unwrap();
        let s = TrustStore::load(&p);
        assert_eq!(s.len(), 1);
        assert!(s.is_approved(ABC));
    }

    #[test]
    fn creates_parent_and_sorted_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/t.json");
        let mut s = TrustStore::load(&p);
        let h2 = content_hash("zzz");
        s.approve(&h2).unwrap();
        s.approve(ABC).unwrap();
        let v: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let mut sorted = v.clone();
        sorted.sort();
        assert_eq!(v, sorted);
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn rejects_invalid_and_full() {
        let d = tempfile::tempdir().unwrap();
        let mut s = TrustStore::load(&d.path().join("t.json"));
        assert!(s.approve("nope").is_err());
        s.approved = (0..MAX_ENTRIES).map(|i| format!("{i:064x}")).collect();
        assert_eq!(s.approve(ABC), Err("trust store full".to_string()));
    }
}
