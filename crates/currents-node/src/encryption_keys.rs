//! Private encryption seeds live in a dedicated owner-only directory. Only signed public records leave it. Each
//! six-hour epoch has its own random seed (never derived from the identity), from which its X25519 and ML-KEM-1024
//! keys come; a seed past retention is deleted once the node is in touch (`net::Retiring`), so mail wrapped to it stays
//! shut to whoever steals the node's files later, identity seed included. Before that, the node keeps the content keys
//! of what it opened with it under its store key (`retiring`, `Node::rekey_before_retire`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use currents_core::keys::Seed;
use currents_core::node_key::{NodeEncryptionKey, NodeHybridKey, ROTATION_MS};

/// Old encryption seeds are kept 14 days (four epochs a day), so mail wrapped to a recent key still opens.
const RETENTION_EPOCHS: i64 = 14 * 4;

pub struct EncryptionKeys {
    dir: PathBuf,
}

impl EncryptionKeys {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("encryption-keys");
        crate::private_fs::create_dir(&dir)?;
        crate::private_fs::check_dir(&dir).context("encryption key directory must be private")?;
        // A copy of a seed in a backup would outlast the seed.
        crate::store::keep_out_of_backups(&dir, "The keys here are deleted after 14 days, so that old mail can't be opened with them. A backup would keep them.")?;
        Ok(Self { dir })
    }

    /// The current interval's signed records (its seed created on first use). Deletes no seed: `delete` does.
    pub fn rotate(&self, identity: &Seed, network: &str, now: i64) -> Result<(NodeEncryptionKey, NodeHybridKey)> {
        let epoch = now.div_euclid(ROTATION_MS);
        ensure!(epoch >= 0, "invalid system clock");
        let mut removed = false;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            // A crash during atomic publication can leave a second link to a private key.
            let unpublished = [".currents-node-", ".islandmail-node-"].iter().any(|p| name.starts_with(p)) && name.ends_with(".tmp");
            if unpublished {
                fs::remove_file(entry.path())?;
                removed = true;
            }
            // A seed of a later interval, made while the clock was ahead, waits for its time.
        }
        if removed { crate::private_fs::sync_dir(&self.dir)?; }
        let secret = crate::config::read_or_create_seed(&self.dir.join(format!("{epoch}.seed")))?;
        Ok((NodeEncryptionKey::issue(identity, network, epoch, &secret), NodeHybridKey::issue(identity, network, epoch, &secret)))
    }

    /// Deletes the seeds of these intervals.
    pub fn delete(&self, epochs: &[i64]) -> Result<()> {
        for e in epochs { fs::remove_file(self.dir.join(format!("{e}.seed")))?; }
        crate::private_fs::sync_dir(&self.dir)
    }

    /// Whether the seed of the interval `epoch` is past retention at `now`.
    pub fn past(epoch: i64, now: i64) -> bool {
        epoch <= now.div_euclid(ROTATION_MS) - RETENTION_EPOCHS
    }

    /// The seeds (epoch, seed) past retention at `now`.
    pub fn retiring(&self, now: i64) -> Result<Vec<(i64, Seed)>> {
        Ok(self.retained()?.into_iter().filter(|(e, _)| Self::past(*e, now)).collect())
    }

    /// Every encryption seed still kept (epoch, seed), newest first: what opens mail wrapped to this node's keys.
    pub fn retained(&self) -> Result<Vec<(i64, Seed)>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let Some(epoch) = entry.file_name().to_str().and_then(|n| n.strip_suffix(".seed")).and_then(|n| n.parse::<i64>().ok())
                else { continue };
            out.push((epoch, crate::config::read_seed(&entry.path())?));
        }
        out.sort_by_key(|e| std::cmp::Reverse(e.0));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_reopen_and_retire_at_the_retention_boundary() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-rotation-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let identity = Seed::generate();
        let keys = EncryptionKeys::new(&dir)?;
        assert!(keys.dir.join("CACHEDIR.TAG").is_file(), "left out of backups");
        let first = keys.rotate(&identity, "net", 0)?;
        assert_eq!(EncryptionKeys::new(&dir)?.rotate(&identity, "net", ROTATION_MS - 1)?, first);
        let second = keys.rotate(&identity, "net", ROTATION_MS)?;
        assert_ne!(first.0.x25519, second.0.x25519);
        assert_ne!(first.1.mlkem, second.1.mlkem);
        assert_eq!(first.0.x25519, first.1.x25519);
        assert_eq!(keys.rotate(&identity, "net", 0)?, first, "a clock that was ahead: the key of this interval, and the later one stays");
        assert_eq!(keys.rotate(&identity, "net", ROTATION_MS)?, second);
        let old = keys.dir.join("0.seed");
        fs::hard_link(&old, keys.dir.join(".currents-node-interrupted.tmp"))?;
        assert!(keys.retiring(RETENTION_EPOCHS * ROTATION_MS - 1)?.is_empty());
        keys.rotate(&identity, "net", RETENTION_EPOCHS * ROTATION_MS - 1)?;
        assert!(old.is_file());
        let past = keys.retiring(RETENTION_EPOCHS * ROTATION_MS)?.iter().map(|(e, _)| *e).collect::<Vec<_>>();
        assert_eq!(past, vec![0]);
        keys.rotate(&identity, "net", RETENTION_EPOCHS * ROTATION_MS)?;
        assert!(old.is_file(), "the date alone deletes none");
        keys.delete(&past)?;
        assert!(!old.exists() && !keys.dir.join(".currents-node-interrupted.tmp").exists());
        assert!(keys.dir.join("1.seed").is_file());
        assert_eq!(keys.retained()?.iter().map(|(e, _)| *e).collect::<Vec<_>>(), vec![RETENTION_EPOCHS, RETENTION_EPOCHS - 1, 1], "newest first, expired gone");
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
