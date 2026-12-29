//! A solo game's moment: the state it was left at, on disk as
//! `<data dir>/moments/<system>.<crc32 hex>.state`. Starting the game continues from it.
//! The bytes are read and written with `slots::load` and `slots::save`.

use std::path::{Path, PathBuf};

use ebobo_console::System;

use super::slots;
use crate::config;

/// The folder of all moments.
pub fn dir() -> PathBuf {
    config::data_dir().join("moments")
}

pub fn path(dir: &Path, system: System, crc32: u32) -> PathBuf {
    dir.join(format!("{}.state", slots::key(system, crc32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_moment_path_is_one_file_per_game() {
        let dir = Path::new("/data/moments");
        assert_eq!(path(dir, System::Nes, 0xAB), Path::new("/data/moments/nes.000000ab.state"));
        assert_ne!(path(dir, System::Nes, 1), path(dir, System::MegaDrive, 1));
        assert_ne!(path(dir, System::Nes, 1), path(dir, System::Nes, 2));
        for slot in 0..slots::SLOTS {
            assert_ne!(path(dir, System::Nes, 1), slots::path(dir, System::Nes, 1, slot));
        }
    }
}
