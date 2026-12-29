//! Portable, ROM-free snapshots. V1 is `EBPG`, version, system, CRC32 LE, then ten
//! fixed positions: battery, moment, four (state, thumbnail) pairs. Each has a Unix
//! timestamp (u64 LE), length (u32 LE; zero means absent), then the raw bytes. SHA-256
//! covers everything before the final 32 bytes. No names, compression or entry counts
//! come from the sender. The same files produce the same archive after a restore.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use ebobo_art::Key;
use ebobo_console::{Console, System};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::{logic, moment, slots};

const COUNT: usize = 2 + 2 * slots::SLOTS as usize;
const THUMB: usize = slots::THUMB_W * slots::THUMB_H * 4;
const MAX_FILE: usize = 1024 * 1024;
const HASH: usize = 32;
const HEADER: usize = 10;
const RECORD: usize = 12;
const MIN_ARCHIVE: usize = HEADER + COUNT * RECORD + HASH;
pub(crate) const MAX_ARCHIVE: usize = MIN_ARCHIVE + (2 + slots::SLOTS as usize) * MAX_FILE + slots::SLOTS as usize * THUMB;

pub(crate) fn file_name(system: System, crc: u32) -> String {
    format!("{}.ebobo", slots::key(system, crc))
}

fn path(root: &Path, system: System, crc: u32, i: usize) -> PathBuf {
    match i {
        0 => root.join("saves").join(logic::save_file_name(system, crc)),
        1 => moment::path(&root.join("moments"), system, crc),
        _ => {
            let state = slots::path(&root.join("states"), system, crc, (i / 2 - 1) as u8);
            if is_thumb(i) { slots::thumb_path(&state) } else { state }
        }
    }
}

fn is_thumb(i: usize) -> bool {
    i > 1 && i % 2 == 1
}

fn header(system: System, crc: u32) -> [u8; HEADER] {
    let mut bytes = *b"EBPG\x01\0\0\0\0\0";
    bytes[5] = match system {
        System::Nes => 1,
        System::MegaDrive => 2,
    };
    bytes[6..].copy_from_slice(&crc.to_le_bytes());
    bytes
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid or incompatible progress archive")
}

/// Refuse links, devices and pipes. Only an absent file counts as an empty slot.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn directory(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn append(out: &mut Vec<u8>, path: &Path, len: u64, limit: usize) -> io::Result<()> {
    if len == 0 || len > limit as u64 {
        return Err(invalid());
    }
    let start = out.len();
    out.reserve(len as usize + 1);
    File::open(path)?.take(len + 1).read_to_end(out)?;
    if out.len() - start != len as usize {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Entry<'a> {
    modified: u64,
    data: &'a [u8],
}

struct Archive<'a> {
    entries: [Entry<'a>; COUNT],
    latest: u64,
}

fn decode(bytes: &[u8], system: System, crc: u32) -> io::Result<Archive<'_>> {
    if !(MIN_ARCHIVE..=MAX_ARCHIVE).contains(&bytes.len()) || bytes[..HEADER] != header(system, crc) {
        return Err(invalid());
    }
    let (body, hash) = bytes.split_at(bytes.len() - HASH);
    if &Sha256::digest(body)[..] != hash {
        return Err(invalid());
    }
    decode_entries(body, system, crc)
}

fn decode_entries(body: &[u8], system: System, crc: u32) -> io::Result<Archive<'_>> {
    let mut remaining = &body[HEADER..];
    let mut entries = [Entry::default(); COUNT];
    let mut latest = None;
    for i in 0..COUNT {
        let (info, rest) = remaining.split_at_checked(RECORD).ok_or_else(invalid)?;
        let modified = u64::from_le_bytes(info[..8].try_into().unwrap());
        let len = u32::from_le_bytes(info[8..].try_into().unwrap()) as usize;
        if len > MAX_FILE || modified > 253_402_300_799 || (len == 0 && modified != 0) {
            return Err(invalid());
        }
        let (data, rest) = rest.split_at_checked(len).ok_or_else(invalid)?;
        remaining = rest;
        if data.is_empty() {
            continue;
        }
        if is_thumb(i) {
            if data.len() != THUMB || entries[i - 1].data.is_empty() {
                return Err(invalid());
            }
        } else {
            if i != 0 {
                Console::validate_state(system, crc, data).map_err(|_| invalid())?;
            }
            latest = Some(modified.max(latest.unwrap_or(0)));
        }
        entries[i] = Entry { modified, data };
    }
    if !remaining.is_empty() {
        return Err(invalid());
    }
    Ok(Archive { entries, latest: latest.ok_or_else(invalid)? })
}

pub(crate) fn inspect(bytes: &[u8], system: System, crc: u32) -> io::Result<u64> {
    Ok(decode(bytes, system, crc)?.latest)
}

pub(crate) fn pack(root: &Path, system: System, crc: u32) -> io::Result<Option<Vec<u8>>> {
    Ok(snapshot(root, system, crc)?.map(|(bytes, _)| bytes))
}

fn snapshot(root: &Path, system: System, crc: u32) -> io::Result<Option<(Vec<u8>, u64)>> {
    for dir in ["saves", "states", "moments"] {
        directory(&root.join(dir))?;
    }
    slots::migrate(root, system, crc)?;
    let mut out = Vec::with_capacity(MIN_ARCHIVE);
    out.extend_from_slice(&header(system, crc));
    for i in 0..COUNT {
        let file = path(root, system, crc, i);
        let Some(info) = metadata(&file)? else {
            out.extend_from_slice(&[0; RECORD]);
            continue;
        };
        let secs = info.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        out.extend_from_slice(&secs.to_le_bytes());
        out.extend_from_slice(&(info.len() as u32).to_le_bytes());
        append(&mut out, &file, info.len(), if is_thumb(i) { THUMB } else { MAX_FILE })?;
    }
    if out.len() == MIN_ARCHIVE - HASH {
        return Ok(None);
    }
    let latest = decode_entries(&out, system, crc)?.latest;
    out.extend_from_slice(&Sha256::digest(&out));
    Ok(Some((out, latest)))
}

fn stage(dir: &Path, bytes: &[u8], modified: Option<u64>) -> io::Result<NamedTempFile> {
    fs::create_dir_all(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    if let Some(secs) = modified {
        tmp.as_file().set_modified(UNIX_EPOCH + Duration::from_secs(secs))?;
    }
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

/// A backup is importable through the same folder picker, even after a later import.
fn backup(root: &Path, system: System, crc: u32, bytes: &[u8]) -> io::Result<PathBuf> {
    let parent = root.join("backups");
    directory(&parent)?;
    fs::create_dir_all(&parent)?;
    let dir = tempfile::Builder::new().prefix(&format!("{}-", slots::key(system, crc))).tempdir_in(parent)?;
    stage(dir.path(), bytes, None)?.persist_noclobber(dir.path().join(file_name(system, crc))).map_err(|e| e.error)?;
    Ok(dir.keep())
}

struct Change {
    target: PathBuf,
    staged: Option<NamedTempFile>,
    old: Option<PathBuf>,
    installed: bool,
}

/// Stage *all* writes and sync the portable backup before moving any original. Rollback
/// only renames files, so it needs no room for a second copy even on a full disk.
fn commit(changes: &mut [Change], scratch: tempfile::TempDir) -> io::Result<()> {
    let result = changes.iter_mut().enumerate().try_for_each(|(i, change)| -> io::Result<()> {
        if metadata(&change.target)?.is_some() {
            let old = scratch.path().join(i.to_string());
            fs::rename(&change.target, &old)?;
            change.old = Some(old);
        }
        if let Some(file) = change.staged.take() {
            file.persist_noclobber(&change.target).map_err(|e| e.error)?;
            change.installed = true;
        }
        Ok(())
    });
    if let Err(err) = result {
        let mut failed = false;
        for change in changes.iter().rev() {
            if let Some(old) = &change.old {
                failed |= fs::rename(old, &change.target).is_err();
            } else if change.installed {
                failed |= fs::remove_file(&change.target).is_err();
            }
        }
        if failed {
            // Do not let TempDir delete an original the filesystem refused to restore.
            let _ = scratch.keep();
            return Err(io::Error::other("could not restore all originals; recovery files retained"));
        }
        return Err(err);
    }
    Ok(())
}

fn install(root: &Path, system: System, crc: u32, archive: Archive<'_>, previous: Option<&[u8]>) -> io::Result<Option<PathBuf>> {
    fs::create_dir_all(root)?;
    let scratch = tempfile::Builder::new().prefix("progress-").tempdir_in(root)?;
    let mut changes = Vec::with_capacity(COUNT + 1);
    for (i, entry) in archive.entries.iter().enumerate() {
        let target = path(root, system, crc, i);
        let staged = if entry.data.is_empty() {
            None
        } else {
            Some(stage(target.parent().unwrap(), entry.data, Some(entry.modified))?)
        };
        changes.push(Change { target, staged, old: None, installed: false });
    }
    let target = slots::restored(root, system, crc);
    if metadata(&target)?.is_none() {
        let marker = stage(target.parent().unwrap(), b"1", None)?;
        changes.push(Change { target, staged: Some(marker), old: None, installed: false });
    }
    let saved = previous.map(|bytes| backup(root, system, crc, bytes)).transpose()?;
    commit(&mut changes, scratch)?;
    Ok(saved)
}

/// Replace the whole set, not just occupied positions. A stale local moment would otherwise
/// silently resume over an imported battery save. Callers handle conflict choice first.
pub(crate) fn restore(root: &Path, system: System, crc: u32, bytes: &[u8]) -> io::Result<Option<PathBuf>> {
    let archive = decode(bytes, system, crc)?;
    let previous = pack(root, system, crc)?;
    if previous.as_deref() == Some(bytes) {
        return Ok(None);
    }
    install(root, system, crc, archive, previous.as_deref())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transfer {
    pub key: Key,
    pub folder: PathBuf,
    pub import: bool,
    // Bind confirmation to *both* snapshots, not to an arbitrary later file at that path.
    confirmed: Option<[[u8; HASH]; 2]>,
}

pub(crate) enum Outcome {
    Conflict { action: Transfer, local: u64, external: u64 },
    Unchanged,
    Saved(Option<PathBuf>),
    Missing,
    Empty,
}

impl Transfer {
    pub fn new(key: Key, folder: PathBuf, import: bool) -> Self {
        Self { key, folder, import, confirmed: None }
    }

    pub fn run(mut self, root: &Path) -> io::Result<Outcome> {
        let Key { system, crc32: crc } = self.key;
        if !fs::symlink_metadata(&self.folder)?.is_dir() {
            return Err(invalid());
        }
        let file = self.folder.join(file_name(system, crc));
        let mut external = Vec::new();
        let remote = if let Some(meta) = metadata(&file)? {
            append(&mut external, &file, meta.len(), MAX_ARCHIVE)?;
            Some(decode(&external, system, crc)?)
        } else if self.import {
            return Ok(Outcome::Missing);
        } else {
            None
        };
        let local = snapshot(root, system, crc)?;
        if !self.import && local.is_none() {
            return Ok(Outcome::Empty);
        }
        if let (Some((here, latest)), Some(there)) = (&local, &remote) {
            if here == &external {
                return Ok(Outcome::Unchanged);
            }
            let hashes = [here[here.len() - HASH..].try_into().unwrap(), external[external.len() - HASH..].try_into().unwrap()];
            if self.confirmed != Some(hashes) {
                self.confirmed = Some(hashes);
                return Ok(Outcome::Conflict { action: self, local: *latest, external: there.latest });
            }
        }
        let local = local.map(|(bytes, _)| bytes);
        let saved = if self.import {
            install(root, system, crc, remote.unwrap(), local.as_deref())?
        } else {
            let temp = stage(&self.folder, local.as_ref().unwrap(), None)?;
            if remote.is_some() {
                let saved = backup(&self.folder, system, crc, &external)?;
                temp.persist(&file).map_err(|e| e.error)?;
                Some(saved)
            } else {
                temp.persist_noclobber(&file).map_err(|e| e.error)?;
                None
            }
        };
        Ok(Outcome::Saved(saved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ebobo_console::Region;

    fn console() -> Console {
        let mut rom = vec![0; 16 + 0x4000];
        rom[..7].copy_from_slice(b"NES\x1a\x01\x00\x02");
        Console::new(&rom, Some(Region::Pal)).unwrap()
    }

    fn put(root: &Path, crc: u32, i: usize, data: &[u8]) -> PathBuf {
        let target = path(root, System::Nes, crc, i);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let mut file = File::create(&target).unwrap();
        file.write_all(data).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64)).unwrap();
        target
    }

    fn resign(bytes: &mut [u8]) {
        let (body, hash) = bytes.split_at_mut(bytes.len() - HASH);
        hash.copy_from_slice(&Sha256::digest(body));
    }

    #[test]
    fn progress_round_trip_all_files_dates_and_backup_with_empty_slots() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let console = console();
        let (system, crc) = (console.system(), console.crc32());
        let state = console.save_state();
        put(from.path(), crc, 0, &[9; 8192]);
        put(from.path(), crc, 1, &state);
        for i in (2..COUNT).step_by(2) {
            put(from.path(), crc, i, &state);
            put(from.path(), crc, i + 1, &[i as u8; THUMB]);
        }
        let bytes = pack(from.path(), system, crc).unwrap().unwrap();
        assert_eq!(inspect(&bytes, system, crc).unwrap(), 1_700_000_008);
        assert!(inspect(&bytes, system, crc ^ 1).is_err());
        assert!(inspect(&bytes, System::MegaDrive, crc).is_err());
        assert!(restore(to.path(), system, crc, &bytes).unwrap().is_none());
        assert_eq!(pack(to.path(), system, crc).unwrap().as_ref(), Some(&bytes));

        let sparse = tempfile::tempdir().unwrap();
        put(sparse.path(), crc, 0, &[2; 8192]);
        let replacement = pack(sparse.path(), system, crc).unwrap().unwrap();
        let backup = restore(to.path(), system, crc, &replacement).unwrap().unwrap();
        assert_eq!(fs::read(backup.join(file_name(system, crc))).unwrap(), bytes);
        assert_eq!(pack(to.path(), system, crc).unwrap(), Some(replacement));
        assert!(!path(to.path(), system, crc, 1).exists());
        assert!(!path(to.path(), system, crc, 9).exists());
    }

    #[test]
    fn progress_rejects_malformed_and_relabelled_saves_without_touching_local_files() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let console = console();
        let (system, crc) = (console.system(), console.crc32());
        put(from.path(), crc, 1, &console.save_state());
        let old = put(to.path(), crc, 0, b"keep me");
        let bytes = pack(from.path(), system, crc).unwrap().unwrap();
        let reject = |blob: &[u8]| {
            assert!(restore(to.path(), system, crc, blob).is_err());
            assert_eq!(fs::read(&old).unwrap(), b"keep me");
            assert!(!path(to.path(), system, crc, 1).exists());
        };
        reject(&bytes[..bytes.len() - 1]);
        let mut changed = bytes.clone();
        let state = HEADER + 2 * RECORD;
        changed[state + 6] ^= 1;
        resign(&mut changed);
        reject(&changed);
        changed.clone_from(&bytes);
        changed[state - 4..state].copy_from_slice(&u32::MAX.to_le_bytes());
        resign(&mut changed);
        reject(&changed);
        changed.clone_from(&bytes);
        changed[state + 11..state + console.save_state().len()].fill(0xff);
        reject(&changed);
        resign(&mut changed);
        reject(&changed);
        assert!(!to.path().join("backups").exists());
    }

    #[test]
    fn progress_md_import_cannot_overwrite_nes_with_same_crc() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let mut rom = vec![0; 0x400];
        rom[..8].copy_from_slice(&[0x00, 0xFF, 0xFE, 0x00, 0, 0, 2, 0]);
        rom[0x100..0x110].copy_from_slice(b"SEGA MEGA DRIVE ");
        let mut md = Console::new(&rom, Some(Region::Japan)).unwrap();
        let (system, crc) = (System::MegaDrive, md.crc32());
        let nes = put(to.path(), crc, 0, b"still here");
        let target = path(from.path(), system, crc, 8);
        slots::save(&md, &target).unwrap();
        let bytes = pack(from.path(), system, crc).unwrap().unwrap();
        restore(to.path(), system, crc, &bytes).unwrap();
        let restored = fs::read(path(to.path(), system, crc, 8)).unwrap();
        md.load_state(&restored).unwrap();
        assert_eq!(fs::read(nes).unwrap(), b"still here");
        assert!(!path(to.path(), System::Nes, crc, 8).exists());
    }

    #[cfg(unix)]
    #[test]
    fn progress_never_follows_archive_or_save_symlinks() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let root = temp.path();
        let key = Key { system: System::Nes, crc32: 1 };
        put(root, 1, 0, b"battery");
        let target = folder.path().join(file_name(key.system, key.crc32));
        let other = folder.path().join("unrelated");
        fs::write(&other, b"do not replace").unwrap();
        symlink(&other, &target).unwrap();
        assert!(Transfer::new(key, folder.path().to_owned(), false).run(root).is_err());
        assert_eq!(fs::read(other).unwrap(), b"do not replace");
        let bytes = pack(root, key.system, key.crc32).unwrap().unwrap();
        symlink(folder.path(), root.join("moments")).unwrap();
        assert!(restore(root, key.system, key.crc32, &bytes).is_err());
    }

    #[test]
    fn progress_failed_commit_rolls_back_replacements_creations_and_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = put(root, 1, 0, b"old");
        let second = put(root, 1, 1, b"delete");
        let third = root.join("created");
        let change = |target, staged| Change { target, staged, old: None, installed: false };
        let mut changes = [
            change(first.clone(), Some(stage(root, b"new", None).unwrap())),
            change(second.clone(), None),
            change(third.clone(), Some(stage(root, b"extra", None).unwrap())),
            change(root.join("missing-parent/file"), Some(stage(root, b"fail", None).unwrap())),
        ];
        assert!(commit(&mut changes, tempfile::tempdir_in(root).unwrap()).is_err());
        assert_eq!(fs::read(first).unwrap(), b"old");
        assert_eq!(fs::read(second).unwrap(), b"delete");
        assert!(!third.exists());
    }

    #[test]
    fn progress_conflict_does_not_authorize_another_snapshot_or_resurrect_legacy_data() {
        let from = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let portable = tempfile::tempdir().unwrap();
        let console = console();
        let key = Key { system: System::Nes, crc32: console.crc32() };
        let legacy = dest.path().join(format!("moments/old-{:08x}.state", key.crc32));
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, console.save_state()).unwrap();
        put(from.path(), key.crc32, 0, b"first");
        let request = |import| Transfer::new(key, portable.path().to_owned(), import);
        assert!(matches!(request(false).run(from.path()).unwrap(), Outcome::Saved(None)));
        let Outcome::Conflict { action, .. } = request(true).run(dest.path()).unwrap() else { panic!() };
        let latest = put(dest.path(), key.crc32, 0, b"changed");
        let Outcome::Conflict { action, .. } = action.run(dest.path()).unwrap() else { panic!() };
        assert_eq!(fs::read(&latest).unwrap(), b"changed");
        assert!(matches!(action.run(dest.path()).unwrap(), Outcome::Saved(Some(_))));
        assert_eq!(fs::read(latest).unwrap(), b"first");
        slots::migrate(dest.path(), key.system, key.crc32).unwrap();
        assert!(!path(dest.path(), key.system, key.crc32, 1).exists());
        assert!(legacy.exists());
    }
}
