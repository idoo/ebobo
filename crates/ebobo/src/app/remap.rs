//! Local gamepad preferences, never part of a save or a room. Buttons are physical
//! positions (including the merged D-pad/left stick), not SDL device or player IDs.

use std::io;
use std::path::{Path, PathBuf};

use ebobo_art::Key;
use ebobo_console::{md::pad as md, nes::pad as nes, System};
use serde::{Deserialize, Serialize};

use crate::input::PadKind;
use super::slots;

// Storage and UI order: south, east, west, north, L1, R1, Back, Start, up, down, left, right.
pub(crate) const BUTTONS: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Action {
    #[default]
    Auto,
    A, B, C, X, Y, Z, TurboA, TurboB, Select, Mode, Start, Up, Down, Left, Right, Off,
}
use Action::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub buttons: [Action; BUTTONS],
}

fn choices(system: System) -> &'static [Action] {
    match system {
        System::Nes => &[A, B, TurboA, TurboB, Select, Start, Up, Down, Left, Right, Off],
        System::MegaDrive => &[A, B, C, X, Y, Z, Mode, Start, Up, Down, Left, Right, Off],
    }
}

fn defaults(system: System, kind: PadKind) -> &'static [Action; BUTTONS] {
    match (system, kind) {
        (System::MegaDrive, _) => &[B, C, A, Y, X, Z, Mode, Start, Up, Down, Left, Right],
        (System::Nes, PadKind::Nintendo) => &[B, A, A, B, TurboB, TurboA, Select, Start, Up, Down, Left, Right],
        (System::Nes, _) => &[A, B, B, A, TurboB, TurboA, Select, Start, Up, Down, Left, Right],
    }
}

pub(crate) fn path(root: &Path, key: Key) -> PathBuf {
    root.join("remaps").join(format!("{}.toml", slots::key(key.system, key.crc32)))
}

impl Profile {
    pub fn load(file: &Path, system: System) -> io::Result<Self> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let profile: Self = toml::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if profile.buttons.iter().any(|a| *a != Auto && !choices(system).contains(a)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "button from another console"));
        }
        Ok(profile)
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        if *self == Self::default() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
        }
        let text = toml::to_string(self).map_err(io::Error::other)?;
        slots::write(file, text.as_bytes())
    }

    pub fn action(&self, system: System, kind: PadKind, row: usize) -> Action {
        match self.buttons[row] {
            Auto => defaults(system, kind)[row],
            action => action,
        }
    }

    /// Cycle from the actual default, not the beginning of a global list. A full lap
    /// restores the controller-specific default, including Nintendo's reversed labels.
    pub fn step(&mut self, system: System, kind: PadKind, row: usize, back: bool) {
        let actions = choices(system);
        let current = self.action(system, kind, row);
        let i = actions.iter().position(|a| *a == current).unwrap();
        let next = actions[(i + if back { actions.len() - 1 } else { 1 }) % actions.len()];
        self.buttons[row] = if next == defaults(system, kind)[row] { Auto } else { next };
    }
}

/// Compile once on launch. The polling loop only merges held masks. Turbo stays
/// separate: solo and netplay expand it against different frame counters.
pub(crate) struct Layout {
    standard: [(u16, u8); BUTTONS],
    nintendo: [(u16, u8); BUTTONS],
}

impl Layout {
    pub fn new(system: System, profile: &Profile) -> Self {
        let layout = |kind| std::array::from_fn(|i| {
            let action = profile.action(system, kind, i);
            let held = match system {
                System::Nes => u16::from(match action {
                    A => nes::A, B => nes::B, Select => nes::SELECT, Start => nes::START,
                    Up => nes::UP, Down => nes::DOWN, Left => nes::LEFT, Right => nes::RIGHT,
                    TurboA => return (0, nes::A), TurboB => return (0, nes::B),
                    Off => 0,
                    _ => unreachable!("invalid NES binding"),
                }),
                System::MegaDrive => match action {
                    A => md::A, B => md::B, C => md::C, X => md::X, Y => md::Y, Z => md::Z,
                    Mode => md::MODE, Start => md::START, Up => md::UP, Down => md::DOWN,
                    Left => md::LEFT, Right => md::RIGHT, Off => 0,
                    _ => unreachable!("invalid Mega Drive binding"),
                },
            };
            (held, 0)
        });
        let standard = layout(PadKind::Xbox);
        let nintendo = if system == System::Nes { layout(PadKind::Nintendo) } else { standard };
        Self { standard, nintendo }
    }

    pub fn bits(&self, kind: PadKind, pressed: [bool; BUTTONS]) -> (u16, u8) {
        let layout = if kind == PadKind::Nintendo { &self.nintendo } else { &self.standard };
        let (mut held, mut turbo) = (0, 0);
        for (down, &(h, t)) in pressed.into_iter().zip(layout) {
            if down {
                held |= h;
                turbo |= t;
            }
        }
        (held, turbo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_round_trip_rename_collision_and_reset() {
        let tmp = tempfile::tempdir().unwrap();
        let file = |system, crc32| path(tmp.path(), Key { system, crc32 });
        let nes = file(System::Nes, 42);
        let md = file(System::MegaDrive, 42);
        let mut profile = Profile::default();
        profile.buttons[0] = TurboB;
        profile.buttons[1] = Off;
        profile.save(&nes).unwrap();
        assert_eq!(Profile::load(&file(System::Nes, 42), System::Nes).unwrap(), profile);
        assert_eq!(Profile::load(&file(System::Nes, 43), System::Nes).unwrap(), Profile::default());
        assert_eq!(Profile::load(&md, System::MegaDrive).unwrap(), Profile::default());
        std::fs::copy(&nes, &md).unwrap();
        assert_eq!(Profile::load(&md, System::MegaDrive).unwrap_err().kind(), io::ErrorKind::InvalidData);
        Profile::default().save(&nes).unwrap();
        assert_eq!(Profile::load(&nes, System::Nes).unwrap(), Profile::default());
        assert!(md.exists());
    }

    #[test]
    fn remap_full_lap_restores_each_pad_family() {
        for system in [System::Nes, System::MegaDrive] {
            for kind in [PadKind::Nintendo, PadKind::SteamDeck] {
                let mut profile = Profile::default();
                for row in 0..BUTTONS {
                    for _ in choices(system) {
                        profile.step(system, kind, row, true);
                    }
                }
                assert_eq!(profile, Profile::default());
            }
        }
    }
}
