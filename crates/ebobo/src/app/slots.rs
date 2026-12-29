//! Save-state slots on disk: `<data dir>/states/<system>.<crc32 hex>.<slot>.state`.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ebobo_console::{Console, Region, StateError, System};

use crate::ui::Text;

/// Slots per game (numbered 1..=SLOTS in the UI, 0-based in code).
pub const SLOTS: u8 = 4;

/// Why a slot did not load.
#[derive(Debug)]
pub enum LoadError {
    /// No file in this slot.
    Empty,
    State(StateError),
    Io(io::Error),
}

impl LoadError {
    /// Toast text for the failure.
    pub fn text(&self) -> Text {
        match self {
            LoadError::Empty => Text::NoQuickSave,
            LoadError::State(StateError::WrongRom) => Text::StateWrongRom,
            LoadError::State(StateError::Version(_)) => Text::StateOldVersion,
            LoadError::State(StateError::BadMagic | StateError::Corrupt) | LoadError::Io(_) => Text::StateCorrupt,
        }
    }
}

/// A dot rather than a hyphen keeps even legacy games named `nes` or `md` distinct.
pub fn key(system: System, crc32: u32) -> String {
    let tag = match system {
        System::Nes => "nes",
        System::MegaDrive => "md",
    };
    format!("{tag}.{crc32:08x}")
}

pub fn path(dir: &Path, system: System, crc32: u32, slot: u8) -> PathBuf {
    dir.join(format!("{}.{}.state", key(system, crc32), slot + 1))
}

/// Both cores store magic, version, CRC and region before the serialized machine.
fn state_id(bytes: &[u8]) -> Option<(System, u32, Region)> {
    let header = bytes.get(..11)?;
    let (system, region) = match (&header[..4], header[10]) {
        (b"EBST", 0) => (System::Nes, Region::Ntsc),
        (b"EBST", 1) => (System::Nes, Region::Pal),
        (b"EBMD", 0) => (System::MegaDrive, Region::Japan),
        (b"EBMD", 1) => (System::MegaDrive, Region::Ntsc),
        (b"EBMD", 2) => (System::MegaDrive, Region::Pal),
        _ => return None,
    };
    Some((system, u32::from_le_bytes(header[6..10].try_into().unwrap()), region))
}

fn read_id(path: &Path) -> io::Result<Option<(System, u32, Region)>> {
    let mut header = [0; 11];
    match fs::File::open(path)?.read_exact(&mut header) {
        Ok(()) => Ok(state_id(&header)),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(err) => Err(err),
    }
}

/// Identify old `<anything>-<crc>.<suffix>` files without knowing the old ROM name.
/// One directory pass at launch or transfer, never during play.
fn legacy(dir: &Path, crc: &str, mut visit: impl FnMut(&str, &Path) -> io::Result<()>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((_, tail)) = name.to_str().and_then(|s| s.rsplit_once('-')) else { continue };
        let Some(suffix) = tail.strip_prefix(crc).and_then(|s| s.strip_prefix('.')) else { continue };
        if entry.file_type()?.is_file() {
            visit(suffix, &entry.path())?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Candidate(Option<(SystemTime, PathBuf)>);

impl Candidate {
    fn consider(&mut self, source: &Path) -> io::Result<()> {
        let modified = fs::metadata(source)?.modified()?;
        if self.0.as_ref().is_none_or(|(time, path)| (modified, source) > (*time, path.as_path())) {
            self.0 = Some((modified, source.to_owned()));
        }
        Ok(())
    }

    fn publish(self, target: impl FnOnce() -> PathBuf, with_thumb: bool) -> io::Result<()> {
        let Some((modified, source)) = self.0 else { return Ok(()) };
        let target = target();
        let linked = link_missing(&source, &target)?;
        if !with_thumb {
            return Ok(());
        }
        let picture = thumb_path(&target);
        if picture.try_exists()? {
            return Ok(());
        }
        let thumb = thumb_path(&source);
        let meta = match fs::symlink_metadata(&thumb) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if !meta.is_file() || meta.len() != (THUMB_W * THUMB_H * 4) as u64 {
            return Ok(());
        }
        // Interrupted between the two files? Repair the pair only when the
        // existing state is still the exact one this picture was made for.
        if linked || (saved_at(&target) == Some(modified) && fs::read(&target)? == fs::read(&source)?) {
            link_missing(&thumb, &picture)?;
        }
        Ok(())
    }
}

/// Both names are in the same directory. Linking publishes the complete file with
/// its original timestamp, atomically refusing to replace even a concurrent import.
/// All subsequent ebobo writes replace a name by rename, leaving the old save intact.
fn link_missing(source: &Path, target: &Path) -> io::Result<bool> {
    match fs::hard_link(source, target) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => {
            // FAT/exFAT report different errors across drivers, even for an
            // existing target. This shortcut is not the no-clobber guarantee.
            if target.try_exists()? {
                return Ok(false);
            }
            let file = fs::File::open(source)?;
            let meta = file.metadata()?;
            copy_missing(file, &meta, target)
        }
    }
}

/// Stage beside the destination, never under its final name. A failed copy
/// drops the temporary file; a crash can leave only an unrelated scratch name,
/// so the next migration can start again from the untouched legacy save.
fn copy_missing(mut source: impl Read, meta: &fs::Metadata, target: &Path) -> io::Result<bool> {
    let mut temp = tempfile::NamedTempFile::new_in(target.parent().unwrap())?;
    if io::copy(&mut source, &mut temp)? != meta.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "save size changed during migration"));
    }
    temp.as_file().set_modified(meta.modified()?)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(target) {
        Ok(_) => Ok(true),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err.error),
    }
}

/// Existing canonical files always win. For each missing one pick the latest
/// legacy copy independently; a picture belongs only to its matching state.
pub fn migrate(root: &Path, system: System, crc32: u32) -> io::Result<()> {
    migrate_for_play(root, system, crc32, true)
}

/// An import is a complete snapshot. Empty slots must not refill from pre-import files.
pub(super) fn restored(root: &Path, system: System, crc32: u32) -> PathBuf {
    root.join("states").join(format!("{}.restored", key(system, crc32)))
}

/// `--fresh` and timed runs must not create even a link in `moments/`.
pub(super) fn migrate_for_play(root: &Path, system: System, crc32: u32, keep_moment: bool) -> io::Result<()> {
    if restored(root, system, crc32).try_exists()? {
        return Ok(());
    }
    let crc = format!("{crc32:08x}");
    let moments = root.join("moments");
    let states = root.join("states");
    let saves = root.join("saves");
    let mut moment = Candidate::default();
    let mut slots: [Candidate; SLOTS as usize] = Default::default();
    // Raw battery files carry no system tag. A state of the same original game
    // disambiguates two systems with the same CRC.
    let mut owners = std::collections::HashMap::<_, Option<System>>::new();
    for (dir, numbered) in [(&moments, false), (&states, true)] {
        legacy(dir, &crc, |suffix, source| {
            let (candidate, stem) = if numbered {
                let Some([slot]) = suffix.strip_suffix(".state").map(str::as_bytes) else { return Ok(()) };
                if !(b'1'..=b'0' + SLOTS).contains(slot) {
                    return Ok(());
                }
                let stem = Path::new(source.file_stem().unwrap()).file_stem().unwrap();
                (&mut slots[(slot - b'1') as usize], stem)
            } else if suffix == "state" {
                (&mut moment, source.file_stem().unwrap())
            } else {
                return Ok(());
            };
            let Some((owner, id, _)) = read_id(source)? else { return Ok(()) };
            let known = owners.entry(stem.to_owned()).or_insert(Some(owner));
            if id != crc32 || *known != Some(owner) {
                *known = None;
            }
            if id == crc32 && owner == system && (numbered || keep_moment) {
                candidate.consider(source)?;
            }
            Ok(())
        })?;
    }
    let mut battery = Candidate::default();
    let other = match system {
        System::Nes => System::MegaDrive,
        System::MegaDrive => System::Nes,
    };
    let other_save = saves.join(super::logic::save_file_name(other, crc32));
    legacy(&saves, &crc, |suffix, source| {
        if suffix == "sav" {
            let belongs = match owners.get(source.file_stem().unwrap()) {
                Some(owner) => *owner == Some(system),
                None => !other_save.try_exists()?,
            };
            if belongs {
                battery.consider(source)?;
            }
        }
        Ok(())
    })?;
    battery.publish(|| saves.join(super::logic::save_file_name(system, crc32)), false)?;
    moment.publish(|| super::moment::path(&moments, system, crc32), false)?;
    for (slot, candidate) in slots.into_iter().enumerate() {
        candidate.publish(|| path(&states, system, crc32, slot as u8), true)?;
    }
    Ok(())
}

/// Writes the state atomically: a temp file next to it, then rename over the old one.
pub fn save(console: &Console, path: &Path) -> io::Result<()> {
    write(path, &console.save_state())
}

/// Writes a file atomically (temp file `<path>.tmp`, then a rename over the old file),
/// creating the directory; a crash mid-write never leaves a cut file. Save states, battery
/// saves and received ROMs all go through it.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Renaming a ROM can also drop a region tag, e.g. `(Europe)`. Resume with the
/// original timing in that case, without weakening the cores' checks or replacing
/// the live machine on a failed load.
pub fn load(console: &mut Console, path: &Path, rom: &[u8]) -> Result<(), LoadError> {
    let bytes = fs::read(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => LoadError::Empty,
        _ => LoadError::Io(e),
    })?;
    if let Some((system, crc, region)) = state_id(&bytes) {
        if system == console.system() && crc == console.crc32() && region != console.region() {
            let mut original = Console::new(rom, Some(region)).map_err(|_| LoadError::State(StateError::WrongRom))?;
            original.set_multitap(console.multitap());
            original.load_state(&bytes).map_err(LoadError::State)?;
            *console = original;
            return Ok(());
        }
    }
    console.load_state(&bytes).map_err(LoadError::State)
}

/// When the slot was last written (`None` = empty).
pub fn saved_at(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Size of a slot's picture, pixels.
pub const THUMB_W: usize = 64;
pub const THUMB_H: usize = 48;

/// The picture file of a slot: the state's name with `thumb` in place of `state`.
pub fn thumb_path(state_path: &Path) -> PathBuf {
    state_path.with_extension("thumb")
}

/// Shrinks a `w`x`h` straight-RGBA frame to `THUMB_W`x`THUMB_H` opaque RGBA: every thumbnail
/// pixel is the average of the block of frame pixels it covers. A frame with no pixels (or a
/// buffer shorter than `w * h * 4`) gives a black picture.
pub fn shrink(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(THUMB_W * THUMB_H * 4);
    let usable = w > 0 && h > 0 && rgba.len() >= w * h * 4;
    for oy in 0..THUMB_H {
        for ox in 0..THUMB_W {
            let mut sum = [0u32; 3];
            let mut n = 0u32;
            if usable {
                // The block never is empty, also when the frame is smaller than the thumbnail.
                let (x0, y0) = (ox * w / THUMB_W, oy * h / THUMB_H);
                let x1 = ((ox + 1) * w / THUMB_W).max(x0 + 1);
                let y1 = ((oy + 1) * h / THUMB_H).max(y0 + 1);
                for y in y0..y1 {
                    for p in rgba[(y * w + x0) * 4..(y * w + x1) * 4].chunks_exact(4) {
                        sum[0] += p[0] as u32;
                        sum[1] += p[1] as u32;
                        sum[2] += p[2] as u32;
                        n += 1;
                    }
                }
            }
            let n = n.max(1);
            out.extend_from_slice(&[(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]);
        }
    }
    out
}

/// Writes a slot's picture (atomically, like the state).
pub fn save_thumb(path: &Path, thumb: &[u8]) -> io::Result<()> {
    write(path, thumb)
}

/// A slot's picture; `None` when there is none or the file is not a whole picture.
pub fn load_thumb(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok().filter(|b| b.len() == THUMB_W * THUMB_H * 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `None` (after a notice) when the test ROMs were not fetched.
    fn nestest() -> Option<(Console, Vec<u8>)> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../ebobo-core/tests/roms/nestest/nestest.nes");
        let Ok(rom) = std::fs::read(path) else {
            println!("test ROMs missing: run scripts/fetch-test-roms.sh");
            return None;
        };
        Some((Console::new(&rom, None).unwrap(), rom))
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ebobo-slots-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn app_slot_rename_recovers_battery_picture_and_pal_moment() {
        use super::super::{logic, moment};

        let root = tmp_dir("rename");
        // NROM with a battery. Renaming drops the old file's `(Europe)` override.
        let mut rom = vec![0; 16 + 0x4000 + 0x2000];
        rom[..7].copy_from_slice(b"NES\x1a\x01\x01\x02");
        let mut old = Console::new(&rom, Some(Region::Pal)).unwrap();
        let crc = old.crc32();
        let stem = format!("Old.name-A (Europe)-{crc:08x}");
        let legacy_battery = root.join(format!("saves/{stem}.sav"));
        let legacy_state = root.join(format!("states/{stem}.3.state"));
        let legacy_moment = root.join(format!("moments/{stem}.state"));
        let thumb = vec![7; THUMB_W * THUMB_H * 4];
        old.load_battery_ram(&[11]);
        write(&legacy_battery, old.battery_ram().unwrap()).unwrap();
        old.load_battery_ram(&[22]);
        save(&old, &legacy_state).unwrap();
        save_thumb(&thumb_path(&legacy_state), &thumb).unwrap();
        old.load_battery_ram(&[33]);
        save(&old, &legacy_moment).unwrap();

        let mut renamed = Console::new(&rom, None).unwrap();
        assert_eq!(renamed.region(), Region::Ntsc);
        let battery = root.join("saves").join(logic::save_file_name(System::Nes, crc));
        let state = path(&root.join("states"), System::Nes, crc, 2);
        let resume = moment::path(&root.join("moments"), System::Nes, crc);
        migrate_for_play(&root, renamed.system(), renamed.crc32(), false).unwrap();
        assert!(!resume.exists());
        assert_eq!(fs::read(&battery).unwrap()[0], 11);
        // A crash before publishing the thumbnail shouldn't strand it forever.
        fs::remove_file(thumb_path(&state)).unwrap();
        migrate(&root, renamed.system(), renamed.crc32()).unwrap();
        load(&mut renamed, &resume, &rom).unwrap();
        assert_eq!(renamed.region(), Region::Pal);
        assert_eq!(renamed.battery_ram().unwrap()[0], 33);
        let mut renamed = Console::new(&rom, None).unwrap();
        load(&mut renamed, &state, &rom).unwrap();
        assert_eq!(renamed.battery_ram().unwrap()[0], 22);
        assert_eq!(load_thumb(&thumb_path(&state)), Some(thumb));
        assert_eq!(saved_at(&state), saved_at(&legacy_state));

        // Writing the new file must neither alter the backup nor re-import it.
        write(&battery, b"new").unwrap();
        migrate(&root, System::Nes, crc).unwrap();
        assert_eq!(fs::read(&battery).unwrap(), b"new");
        assert_eq!(fs::read(&legacy_battery).unwrap()[0], 11);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn app_slot_collision_prefers_canonical_then_newest_matching_pair() {
        use std::time::{Duration, UNIX_EPOCH};

        let root = tmp_dir("collision");
        let states = root.join("states");
        let saves = root.join("saves");
        let crc = 0x1234_abcd_u32;
        let slot = path(&states, System::Nes, crc, 0);
        let existing = path(&states, System::Nes, crc, 1);
        write(&existing, b"imported").unwrap();
        let mut original = vec![0; THUMB_W * THUMB_H * 4];
        save_thumb(&thumb_path(&existing), &original).unwrap();
        for (name, magic, id, order) in [
            ("older", b"EBST", crc, 1u8),
            ("newer", b"EBST", crc, 2),
            ("md", b"EBMD", crc, 3),
            ("wrong", b"EBST", crc + 1, 4),
        ] {
            let mut bytes = [0; 12];
            bytes[..4].copy_from_slice(magic);
            bytes[6..10].copy_from_slice(&id.to_le_bytes());
            bytes[11] = order;
            let source = states.join(format!("{name}-{crc:08x}.1.state"));
            write(&source, &bytes).unwrap();
            let date = UNIX_EPOCH + Duration::from_secs(1_600_000_000 + u64::from(order) * 60);
            fs::File::options().write(true).open(&source).unwrap().set_modified(date).unwrap();
            original.fill(order);
            save_thumb(&thumb_path(&source), &original).unwrap();
        }
        fs::copy(states.join("newer-1234abcd.1.state"), states.join("newer-1234abcd.2.state")).unwrap();
        write(&saves.join("md-1234abcd.sav"), b"genesis").unwrap();
        write(&saves.join("newer-1234abcd.sav"), b"nes").unwrap();
        migrate(&root, System::Nes, crc).unwrap();
        migrate(&root, System::MegaDrive, crc).unwrap();
        migrate(&root, System::Nes, crc + 1).unwrap();
        assert_eq!(fs::read(&slot).unwrap()[11], 2);
        assert_eq!(load_thumb(&thumb_path(&slot)).unwrap()[0], 2);
        assert_eq!(fs::read(&existing).unwrap(), b"imported");
        assert_eq!(load_thumb(&thumb_path(&existing)).unwrap()[0], 0);
        assert_eq!(fs::read(path(&states, System::MegaDrive, crc, 0)).unwrap()[11], 3);
        assert_eq!(fs::read(saves.join("nes.1234abcd.sav")).unwrap(), b"nes");
        assert_eq!(fs::read(saves.join("md.1234abcd.sav")).unwrap(), b"genesis");
        assert!(!path(&states, System::Nes, crc + 1, 0).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn app_slot_copy_fallback_recovers_after_short_read_and_never_replaces_import() {
        let root = tmp_dir("copy");
        let source = root.join("old-000000ab.sav");
        let target = root.join("nes.000000ab.sav");
        let bytes = b"saved progress";
        write(&source, bytes).unwrap();
        let meta = fs::metadata(&source).unwrap();

        let err = copy_missing(&bytes[..3], &meta, &target).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(fs::read_dir(&root).unwrap().all(|e| e.unwrap().path() == source));

        assert!(copy_missing(fs::File::open(&source).unwrap(), &meta, &target).unwrap());
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert_eq!(saved_at(&target), saved_at(&source));

        // Another writer may have published after the existence check.
        write(&target, b"later import").unwrap();
        assert!(!copy_missing(&bytes[..], &meta, &target).unwrap());
        assert_eq!(fs::read(&target).unwrap(), b"later import");
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn app_slot_raw_battery_without_states_is_not_claimed_twice() {
        let root = tmp_dir("battery");
        let saves = root.join("saves");
        write(&saves.join("A title-000000ab.sav"), b"progress").unwrap();
        migrate(&root, System::MegaDrive, 0xab).unwrap();
        migrate(&root, System::Nes, 0xab).unwrap();
        assert_eq!(fs::read(saves.join("md.000000ab.sav")).unwrap(), b"progress");
        assert!(!saves.join("nes.000000ab.sav").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn app_slot_save_load_roundtrip() {
        let dir = tmp_dir("roundtrip").join("states");
        let Some((mut nes, rom)) = nestest() else { return };
        for _ in 0..30 {
            nes.run_frame([0; 4]);
        }
        let crc = nes.crc32();
        let p = path(&dir, nes.system(), crc, 2);
        assert_eq!(p.file_name().unwrap().to_str().unwrap(), format!("nes.{crc:08x}.3.state"));
        assert!(saved_at(&p).is_none());
        save(&nes, &p).unwrap();
        assert!(p.is_file());
        assert!(!p.with_extension("state.tmp").exists());
        assert!(saved_at(&p).is_some());
        let mut fresh = Console::new(&rom, None).unwrap();
        assert_ne!(fresh.state_hash(), nes.state_hash());
        load(&mut fresh, &p, &rom).unwrap();
        assert_eq!(fresh.state_hash(), nes.state_hash());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn app_slot_load_errors() {
        let Some((mut nes, rom)) = nestest() else { return };
        let dir = tmp_dir("errors");
        std::fs::create_dir_all(&dir).unwrap();
        let missing = load(&mut nes, &dir.join("none.state"), &rom).unwrap_err();
        assert!(matches!(missing, LoadError::Empty));
        assert_eq!(missing.text(), Text::NoQuickSave);
        let junk = dir.join("junk.state");
        std::fs::write(&junk, b"not a state").unwrap();
        assert_eq!(load(&mut nes, &junk, &rom).unwrap_err().text(), Text::StateCorrupt);
        let mut good = nes.save_state();
        good.truncate(good.len() / 2);
        let cut = dir.join("cut.state");
        std::fs::write(&cut, &good).unwrap();
        assert_eq!(load(&mut nes, &cut, &rom).unwrap_err().text(), Text::StateCorrupt);
        assert_eq!(LoadError::State(StateError::WrongRom).text(), Text::StateWrongRom);
        assert_eq!(LoadError::State(StateError::Version(0)).text(), Text::StateOldVersion);
        assert_eq!(LoadError::State(StateError::BadMagic).text(), Text::StateCorrupt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_slot_thumb_shrinks_both_frame_sizes() {
        for (w, h) in [(256usize, 240usize), (320, 224)] {
            let mut frame = Vec::with_capacity(w * h * 4);
            for _ in 0..h {
                for x in 0..w {
                    frame.extend_from_slice(if x < w / 2 { &[255, 0, 0, 7] } else { &[0, 0, 255, 7] });
                }
            }
            let t = shrink(&frame, w, h);
            assert_eq!(t.len(), THUMB_W * THUMB_H * 4, "{w}x{h}");
            for y in 0..THUMB_H {
                for x in 0..THUMB_W {
                    let i = (y * THUMB_W + x) * 4;
                    let want = if x < THUMB_W / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] };
                    assert_eq!(t[i..i + 4], want, "{w}x{h} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn app_slot_thumb_file_must_be_whole() {
        let dir = tmp_dir("thumb");
        let p = thumb_path(&path(&dir, System::Nes, 0xAB, 0));
        assert_eq!(p.file_name().unwrap().to_str().unwrap(), "nes.000000ab.1.thumb");
        assert!(load_thumb(&p).is_none());
        let thumb = shrink(&[9; 8 * 8 * 4], 8, 8);
        save_thumb(&p, &thumb).unwrap();
        assert_eq!(load_thumb(&p), Some(thumb.clone()));
        std::fs::write(&p, &thumb[..100]).unwrap();
        assert!(load_thumb(&p).is_none(), "a cut file is no picture");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
