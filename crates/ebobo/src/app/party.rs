//! Local names for online save groups. Only the numeric ID goes on the wire, so a
//! guest can host the same group later by entering its name, even on another device.

use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{netsave, slots};

pub(crate) const NAME_MAX: usize = 15;

fn id(name: &str) -> u32 {
    let digest = Sha256::digest(name.to_lowercase().as_bytes());
    u32::from_be_bytes(digest[..4].try_into().unwrap()).max(1)
}

#[derive(Default)]
pub(crate) struct Groups(Vec<(u32, String)>);

impl Groups {
    pub(crate) fn load() -> Self {
        Self::read(&netsave::dir(0))
    }

    fn read(root: &Path) -> Self {
        let mut groups = Self::default();
        let Ok(entries) = root.read_dir() else { return groups };
        for entry in entries.flatten() {
            let Ok(key) = u32::from_str_radix(&entry.file_name().to_string_lossy(), 16) else { continue };
            let Ok(name) = std::fs::read_to_string(entry.path().join("name")) else { continue };
            if !name.is_empty() && name.chars().count() <= NAME_MAX && id(&name) == key {
                groups.0.push((key, name));
            }
        }
        groups.0.sort_unstable_by(|a, b| a.1.cmp(&b.1));
        groups
    }

    pub(crate) fn add(&mut self, name: String) -> io::Result<u32> {
        self.store(&netsave::dir(0), name)
    }

    fn store(&mut self, root: &Path, name: String) -> io::Result<u32> {
        let key = id(&name);
        if let Some(previous) = self.name(key) {
            if previous.to_lowercase() != name.to_lowercase() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            return Ok(key);
        }
        slots::write(&root.join(format!("{key:08x}/name")), name.as_bytes())?;
        let pos = self.0.partition_point(|(_, s)| s < &name);
        self.0.insert(pos, (key, name));
        Ok(key)
    }

    pub(crate) fn name(&self, key: u32) -> Option<&str> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, name)| name.as_str())
    }

    pub(crate) fn next(&self, current: u32, back: bool) -> u32 {
        let n = self.0.len() + 1;
        let pos = self.0.iter().position(|(key, _)| *key == current).map_or(0, |i| i + 1);
        let next = if back { (pos + n - 1) % n } else { (pos + 1) % n };
        if next == 0 { 0 } else { self.0[next - 1].0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_groups_survive_restart_and_cycle_through_legacy_saves() {
        let root = std::env::temp_dir().join(format!("ebobo-parties-{}", std::process::id()));
        let mut groups = Groups::default();
        let a = groups.store(&root, "Друзья".into()).unwrap();
        let b = groups.store(&root, "Family".into()).unwrap();
        let mut reopened = Groups::read(&root);
        assert_eq!(reopened.store(&root, "друзья".into()).unwrap(), a);
        assert_eq!(reopened.name(a), Some("Друзья"));
        assert_eq!(reopened.next(0, false), b);
        assert_eq!(reopened.next(b, false), a);
        assert_eq!(reopened.next(a, false), 0);
        assert_eq!(reopened.next(0, true), a);
        assert_ne!(netsave::dir(a), netsave::dir(b));
        assert_ne!(netsave::dir(a), netsave::dir(0));
        std::fs::remove_dir_all(root).unwrap();
    }
}
