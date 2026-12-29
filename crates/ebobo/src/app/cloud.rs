//! A synced folder is eventually consistent: a lock or a mutable `latest` file on one
//! machine cannot protect another. Each revision is an immutable, importable archive
//! in its own directory. The name binds its contents to its parent(s). Concurrent
//! writers make sibling leaves, never replacements. Clocks are only for display.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use ebobo_console::{Console, System};
use sha2::{Digest, Sha256};

use super::{App, RomEntry, config, progress, slots};
use crate::i18n::S;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "incomplete or changed cloud save")
}

// Keep filenames comfortably inside Windows path limits, including two-parent merges.
fn digest(data: &[u8]) -> String {
    let hash = Sha256::digest(data);
    format!("{:032x}", u128::from_be_bytes(hash[..16].try_into().unwrap()))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

fn directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() { Ok(()) } else { Err(invalid()) }
}

// Never create the selected folder itself: a missing mount must remain missing.
fn create_child(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => directory(path),
        other => other,
    }
}

fn enable(folder: &Path) -> io::Result<()> {
    if !folder.is_absolute() || folder.to_str().is_none() {
        return Err(invalid());
    }
    let dir = folder.join("ebobo");
    create_child(&dir)?;
    tempfile::NamedTempFile::new_in(&dir)?.close()
}

struct Store {
    root: PathBuf,
    dir: PathBuf,
    // Per machine and provider folder. Never put this mutable cursor in the cloud.
    cursor: PathBuf,
    system: System,
    crc: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct Version {
    hash: String,
    at: u64,
}

struct Head {
    name: String,
    version: Version,
}

impl Head {
    fn id(&self) -> &str { &self.name[..32] }
}

struct Plan {
    store: Store,
    local: Option<Version>,
    heads: Vec<Head>,
    conflict: bool,
    pull: bool,
}

pub(super) struct Session {
    store: Store,
    parent: Option<Head>,
}

impl Store {
    fn new(root: PathBuf, folder: &Path, system: System, crc: u32) -> Self {
        let key = slots::key(system, crc);
        let provider = digest(folder.as_os_str().as_encoded_bytes());
        let cursor = root.join("cloud").join(provider).join(&key);
        Self { root, dir: folder.join("ebobo").join(key), cursor, system, crc }
    }

    fn version(&self, bytes: &[u8]) -> io::Result<Version> {
        let at = progress::inspect(bytes, self.system, self.crc)?;
        Ok(Version { hash: digest(bytes), at })
    }

    fn pack(&self) -> io::Result<Option<Vec<u8>>> {
        progress::pack(&self.root, self.system, self.crc)
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let folder = self.dir.join(name);
        directory(&folder)?;
        let path = folder.join(progress::file_name(self.system, self.crc));
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() > progress::MAX_ARCHIVE as u64 { return Err(invalid()); }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        fs::File::open(path)?.take(progress::MAX_ARCHIVE as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > progress::MAX_ARCHIVE || digest(format!("{}{}", digest(&bytes), &name[32..]).as_bytes()) != name[..32] {
            return Err(invalid());
        }
        Ok(bytes)
    }

    fn cursor(&self) -> io::Result<Option<String>> {
        match fs::read_to_string(&self.cursor) {
            Ok(value) if valid_id(&value) => Ok(Some(value)),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn remember(&self, head: &Head) -> io::Result<()> {
        let parent = self.cursor.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(head.id().as_bytes())?;
        temp.persist(&self.cursor).map_err(|e| e.error)?;
        Ok(())
    }

    // Scan directory names only. Read the actual archive only for a tip or our last
    // common ancestor. A partial download (even an empty stale tree) is not a reset.
    fn leaves(&self, base: Option<&str>) -> io::Result<(Vec<String>, Option<String>)> {
        directory(self.dir.parent().unwrap())?;
        match directory(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && base.is_none() => return Ok((Vec::new(), None)),
            other => other?,
        }
        let mut nodes = BTreeMap::new();
        let mut parents = HashSet::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| invalid())?;
            if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") { continue; }
            let mut ids = name.split('-');
            let id = ids.next().unwrap();
            if !entry.file_type()?.is_dir() || !valid_id(id) { return Err(invalid()); }
            for parent in ids {
                if parent == id || !valid_id(parent) { return Err(invalid()); }
                parents.insert(parent.to_owned());
            }
            if nodes.insert(id.to_owned(), name).is_some() { return Err(invalid()); }
        }
        let ancestor = base.map(|id| nodes.get(id).cloned().ok_or_else(invalid)).transpose()?;
        for id in parents {
            nodes.remove(&id).ok_or_else(invalid)?;
        }
        if nodes.is_empty() && ancestor.is_some() { return Err(invalid()); }
        Ok((nodes.into_values().collect(), ancestor))
    }

    fn local(&self) -> io::Result<Option<Version>> {
        self.pack()?.map(|bytes| self.version(&bytes)).transpose()
    }

    fn scan(self, local: Option<Version>) -> io::Result<Plan> {
        let cursor = self.cursor()?;
        let (names, ancestor) = self.leaves(cursor.as_deref())?;
        let mut heads = Vec::with_capacity(names.len());
        for name in names {
            let version = self.version(&self.read(&name)?)?;
            heads.push(Head { name, version });
        }
        let mut conflict = heads.len() > 1;
        let mut pull = false;
        if let [head] = &heads[..] {
            match &local {
                None => pull = true,
                Some(local) if local.hash == head.version.hash => {}
                Some(_) if ancestor.as_ref() == Some(&head.name) => {} // only local changed
                Some(local) => {
                    pull = match ancestor {
                        Some(base) => digest(&self.read(&base)?) == local.hash,
                        None => false,
                    };
                    conflict = !pull;
                }
            }
        }
        Ok(Plan { store: self, local, heads, conflict, pull })
    }

    fn publish(&self, bytes: &[u8], version: &Version, parents: &[&str]) -> io::Result<String> {
        let mut suffix = String::new();
        for id in parents {
            suffix.push('-');
            suffix.push_str(id);
        }
        let id = digest(format!("{}{suffix}", version.hash).as_bytes());
        let name = format!("{id}{suffix}");
        directory(self.dir.parent().unwrap())?;
        create_child(&self.dir)?;
        let staging = tempfile::tempdir_in(&self.dir)?;
        let path = staging.path().join(progress::file_name(self.system, self.crc));
        let mut file = fs::File::create_new(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // A nonempty directory is never overwritten by rename. Two writers may
        // independently have produced the very same revision.
        if let Err(e) = fs::rename(staging.path(), self.dir.join(&name)) {
            if self.read(&name).as_deref().ok() != Some(bytes) { return Err(e); }
        }
        Ok(name)
    }
}

impl Plan {
    // Local, if present, followed by every distinct competing cloud leaf. Keep
    // indices stable from presentation through confirmation, even for equal dates.
    fn choices(&self) -> impl Iterator<Item = (Option<&Head>, &Version)> {
        self.local.iter().map(|v| (None, v)).chain(self.heads.iter()
            .filter(|h| self.local.as_ref() != Some(&h.version)).map(|h| (Some(h), &h.version)))
    }

    fn apply(mut self, choice: usize) -> io::Result<Session> {
        let remote = if self.conflict {
            self.choices().nth(choice).ok_or_else(invalid)?.0
        } else if self.pull { self.heads.first() } else { None };
        let local = if self.conflict || self.pull {
            let local = self.store.pack()?;
            if local.as_deref().map(digest).as_ref() != self.local.as_ref().map(|v| &v.hash) { return Err(invalid()); }
            local
        } else { None };
        if self.conflict {
            let (names, _) = self.store.leaves(None)?;
            if names.iter().ne(self.heads.iter().map(|h| &h.name)) { return Err(invalid()); }
            // A placeholder can disappear or be edited without changing its
            // directory name. Check the losing backups too before merging.
            for head in &self.heads {
                if remote.is_none_or(|selected| selected.name != head.name) {
                    self.store.read(&head.name)?;
                }
            }
        }
        let selected = match remote {
            Some(head) => {
                let bytes = self.store.read(&head.name)?;
                // restore backs up the whole old local set before replacing it.
                self.store.version(&bytes)?;
                progress::restore(&self.store.root, self.store.system, self.store.crc, &bytes)?;
                Some(bytes)
            }
            None => local,
        };
        let parent = if self.conflict {
            // Old remote archives remain at their original paths as backups. A
            // many-way merge uses pairs to keep directory names short on Windows.
            let bytes = selected.as_deref().ok_or_else(invalid)?;
            let version = self.store.version(bytes)?;
            let mut tip = self.heads.pop().ok_or_else(invalid)?;
            if self.heads.is_empty() && tip.version.hash != version.hash {
                tip.name = self.store.publish(bytes, &version, &[tip.id()])?;
            }
            for other in self.heads {
                tip.name = self.store.publish(bytes, &version, &[tip.id(), other.id()])?;
            }
            tip.version = version;
            Some(tip)
        } else { self.heads.pop() };
        if let Some(head) = &parent { self.store.remember(head)?; }
        Ok(Session { store: self.store, parent })
    }
}

impl Session {
    fn finish(self) -> io::Result<()> {
        let Some(bytes) = self.store.pack()? else { return Ok(()) };
        let version = self.store.version(&bytes)?;
        let mut parents = Vec::new();
        if let Some(parent) = &self.parent {
            if parent.version.hash == version.hash { return Ok(()); }
            // A disconnected mount, deleted provider tree or missing parent must
            // not be recreated. The next launch will retry from the local data.
            directory(self.store.dir.parent().unwrap())?;
            directory(&self.store.dir)?;
            self.store.read(&parent.name)?;
            parents.push(parent.id());
        }
        // Only the revision observed at launch is a parent. Never silently absorb
        // a competing update that arrived during play.
        let name = self.store.publish(&bytes, &version, &parents)?;
        self.store.remember(&Head { name, version })
    }
}

pub(super) struct Launch {
    entry: RomEntry,
    rom: Vec<u8>,
    console: Console,
    reading: Option<mpsc::Receiver<io::Result<Plan>>>,
    plan: Option<Plan>,
}

impl App {
    pub(super) fn set_cloud_folder(&mut self, folder: PathBuf) {
        if enable(&folder).is_err() {
            self.ui.error(self.ui.t(S::CloudFolderError));
            return;
        }
        self.config.cloud_dir = Some(folder);
        self.persist();
    }

    pub(super) fn begin_cloud(&mut self, entry: RomEntry, rom: Vec<u8>, console: Console) {
        let folder = self.config.cloud_dir.as_ref().unwrap();
        let store = Store::new(config::data_dir(), folder, console.system(), console.crc32());
        // pack may migrate legacy files: keep it serialized with imports on the
        // main thread. The provider worker is read-only and can be abandoned.
        let local = store.local();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || { let _ = tx.send(local.and_then(|v| store.scan(v))); });
        self.ui.cloud_reading();
        self.cloud_launch = Some(Box::new(Launch { entry, rom, console, reading: Some(rx), plan: None }));
    }

    pub(super) fn poll_cloud(&mut self) {
        let Some(launch) = self.cloud_launch.as_mut() else { return };
        let Some(rx) = &launch.reading else { return };
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(invalid()),
            Ok(result) => result,
        };
        launch.reading = None;
        match result {
            Ok(plan) if plan.conflict => {
                let choices = plan.choices().map(|(h, v)| (h.is_none(), v.at, &v.hash[..6]));
                self.ui.cloud_conflict(&launch.entry.name, choices);
                launch.plan = Some(plan);
            }
            Ok(plan) => {
                launch.plan = Some(plan);
                self.choose_progress(Some(0));
            }
            Err(_) => {
                let Launch { entry, rom, console, .. } = *self.cloud_launch.take().unwrap();
                self.enter_solo(entry, rom, console);
                self.ui.toast(self.ui.t(S::CloudOffline));
            }
        }
    }

    pub(super) fn choose_progress(&mut self, choice: Option<usize>) {
        let Some(launch) = self.cloud_launch.take() else { return };
        let (Some(choice), Some(plan)) = (choice, launch.plan) else { return };
        match plan.apply(choice) {
            Ok(session) => {
                self.cloud_session = Some(session);
                self.enter_solo(launch.entry, launch.rom, launch.console);
            }
            Err(_) => self.fail(self.ui.t(S::CloudFailed)),
        }
    }

    pub(super) fn finish_cloud(&mut self, session: Session, complete: bool) {
        if !complete {
            self.ui.toast(self.ui.text(crate::ui::Text::StateSaveFailed));
        } else if session.finish().is_err() {
            self.ui.toast(self.ui.t(S::CloudPending));
            eprintln!("ebobo: cloud save pending; retrying on next launch");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    const SYSTEM: System = System::Nes;
    const CRC: u32 = 0x1234abcd;

    struct Devices {
        root: tempfile::TempDir,
        synced: PathBuf,
    }

    impl Devices {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let synced = root.path().join("synced");
            fs::create_dir(&synced).unwrap();
            enable(&synced).unwrap();
            Self { root, synced }
        }

        fn store(&self, device: &str) -> Store {
            Store::new(self.root.path().join(device), &self.synced, SYSTEM, CRC)
        }

        fn battery(&self, device: &str) -> PathBuf {
            self.store(device).root.join("saves").join(format!("{}.sav", slots::key(SYSTEM, CRC)))
        }

        fn save(&self, device: &str, value: u8) {
            let path = self.battery(device);
            slots::write(&path, &[value; 16]).unwrap();
            // Equal dates across every device: wall clocks must never decide a winner.
            fs::File::options().write(true).open(path).unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap();
        }

        fn scan(&self, device: &str) -> io::Result<Plan> {
            let store = self.store(device);
            let local = store.local()?;
            store.scan(local)
        }

        fn launch(&self, device: &str) -> Session {
            let plan = self.scan(device).unwrap();
            assert!(!plan.conflict);
            plan.apply(0).unwrap()
        }

        fn seed(&self) {
            let first = self.launch("a");
            self.save("a", 1);
            first.finish().unwrap();
            self.launch("b").finish().unwrap();
            assert_eq!(fs::read(self.battery("b")).unwrap(), [1; 16]);
        }
    }

    #[test]
    fn cloud_follows_ancestry_preserving_the_previous_local_archive() {
        let d = Devices::new();
        d.seed();
        let old = d.store("b").pack().unwrap().unwrap();
        let game = d.launch("a");
        d.save("a", 2);
        game.finish().unwrap();
        d.launch("b").finish().unwrap();
        assert_eq!(fs::read(d.battery("b")).unwrap(), [2; 16]);
        let dir = fs::read_dir(d.store("b").root.join("backups")).unwrap().next().unwrap().unwrap();
        assert_eq!(fs::read(dir.path().join(progress::file_name(SYSTEM, CRC))).unwrap(), old);
        assert_eq!(fs::read_dir(d.store("b").dir).unwrap().count(), 2);
    }

    #[test]
    fn cloud_concurrent_exits_leave_both_branches_until_explicit_choice() {
        let d = Devices::new();
        d.seed();
        let a = d.launch("a");
        let b = d.launch("b");
        d.save("a", 2);
        d.save("b", 3);
        a.finish().unwrap();
        b.finish().unwrap();
        let conflict = d.scan("a").unwrap();
        assert!(conflict.conflict);
        assert_eq!(conflict.choices().count(), 2);
        let old = conflict.heads.iter().map(|h| h.name.clone()).collect::<Vec<_>>();
        conflict.apply(1).unwrap().finish().unwrap();
        assert_eq!(fs::read(d.battery("a")).unwrap(), [3; 16]);
        assert!(!d.scan("b").unwrap().conflict);
        for name in old { d.store("a").read(&name).unwrap(); }
    }

    #[test]
    fn cloud_stale_tree_or_offline_mount_never_resurrects_a_missing_save() {
        let d = Devices::new();
        d.seed();
        let game = d.launch("a");
        d.save("a", 4);
        let away = d.root.path().join("unmounted");
        fs::rename(&d.synced, &away).unwrap();
        assert!(game.finish().is_err());
        assert!(!d.synced.exists());
        fs::create_dir(&d.synced).unwrap();
        enable(&d.synced).unwrap();
        assert!(d.scan("a").is_err());
        assert!(!d.store("a").dir.exists());
        assert_eq!(fs::read(d.battery("a")).unwrap(), [4; 16]);
        fs::rename(&d.synced, d.root.path().join("stale")).unwrap();
        fs::rename(away, &d.synced).unwrap();
        d.launch("a").finish().unwrap();
        d.launch("b").finish().unwrap();
        assert_eq!(fs::read(d.battery("b")).unwrap(), [4; 16]);
    }

    #[test]
    fn cloud_confirmation_expires_on_either_edit_and_local_can_win() {
        let d = Devices::new();
        d.seed();
        d.save("b", 7);
        let a = d.launch("a");
        d.save("a", 5);
        a.finish().unwrap();
        let prompt = d.scan("b").unwrap();
        assert!(prompt.conflict);
        d.save("b", 8);
        assert!(prompt.apply(1).is_err());
        let prompt = d.scan("b").unwrap();
        let a = d.launch("a");
        d.save("a", 6);
        a.finish().unwrap();
        assert!(prompt.apply(0).is_err());
        assert_eq!(fs::read(d.battery("b")).unwrap(), [8; 16]);
        let plan = d.scan("b").unwrap();
        let backup = plan.heads[0].name.clone();
        plan.apply(0).unwrap().finish().unwrap();
        assert_eq!(d.store("b").read(&backup).unwrap(), d.store("a").pack().unwrap().unwrap());
        d.launch("a").finish().unwrap();
        assert_eq!(fs::read(d.battery("a")).unwrap(), [8; 16]);
    }

    #[test]
    fn cloud_broken_or_partial_download_never_replaces_local_data() {
        let d = Devices::new();
        d.seed();
        let a = d.launch("a");
        d.save("a", 2);
        a.finish().unwrap();
        let plan = d.scan("b").unwrap();
        let file = plan.store.dir.join(&plan.heads[0].name).join(progress::file_name(SYSTEM, CRC));
        fs::write(file, b"partial").unwrap();
        assert!(plan.apply(0).is_err());
        assert!(d.scan("b").is_err());
        assert_eq!(fs::read(d.battery("b")).unwrap(), [1; 16]);
    }
}
