//! Serial cartridge saves. Board measurements and product numbers:
//! https://gendev.spritesmind.net/forum/viewtopic.php?t=206
//! The console writes a latch, not an I²C controller. Reads sample the EEPROM's
//! output without advancing it; some software samples while SCL is still low.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wiring {
    Sega,
    Ea,
    Acclaim16,
    Acclaim32,
    Codemasters,
}

#[derive(Clone, Copy)]
pub(super) struct Board {
    wiring: Wiring,
    pub(super) size: usize,
    page: u16,
}

impl Board {
    pub(super) fn detect(product: &str, rom: &[u8], ram: Option<super::RamMap>) -> Option<Self> {
        use Wiring::*;
        let id = product.strip_prefix("GM").unwrap_or(product).trim();
        let id = id.rsplit_once('-').filter(|(_, rev)| rev.len() == 2).map_or(id, |(id, _)| id.trim());
        let checksum = u16::from_be_bytes([rom[0x18E], rom[0x18F]]);
        // A wide, valid RAM range wins over a serial number shared with an SRAM
        // revision (notably Rockman Mega World) or retained by an SRAM conversion.
        if ram.is_some_and(|ram| ram.len() > 2) {
            return None;
        }
        let (wiring, size, page) = match id {
            "T-50176" | "T-50396" => (Ea, 128, 4),
            "T-081326" | "T-81033" => (Acclaim16, 256, 8),
            "T-81406" | "T-081276" => (Acclaim32, 256, 8),
            "T-081586" => (Acclaim32, 2048, 16),
            "T-81576" | "T-81476" => (Acclaim32, 8192, 64),
            "T-120096" => (Codemasters, 1024, 16),
            "00000000" if matches!(checksum, 0x168B | 0xCEE0) => (Codemasters, 1024, 16),
            "00000000" if matches!(checksum, 0x165E | 0x2C41) => (Codemasters, 2048, 16),
            "T-12046" | "MK-1215" | "MK-1228" | "G-5538" | "PR-1993" | "G-4060" => (Sega, 128, 4),
            "T-12053" if checksum == 0xEA80 => (Sega, 128, 4),
            // The serial RA descriptor specifies neither the part nor pinout.
            // The standard Sega board uses one odd byte at $200001.
            _ if &rom[0x1B0..0x1B3] == b"RA\xE8"
                && matches!(super::be32(rom, 0x1B4), 0x20_0000 | 0x20_0001)
                && super::be32(rom, 0x1B8) == 0x20_0001 => (Sega, 128, 4),
            _ => return None,
        };
        Some(Self { wiring, size, page })
    }

    pub(super) fn read(self, chip: &Serial, addr: u32) -> Option<u8> {
        let bit = match (self.wiring, addr) {
            (Wiring::Sega, 0x20_0001) => 0,
            (Wiring::Ea, 0x20_0000) => 7,
            (Wiring::Acclaim16, 0x20_0000) => 1,
            (Wiring::Acclaim32, 0x20_0000..=0x2F_FFFF) if !chip.rom && addr & 1 != 0 => 0,
            (Wiring::Codemasters, 0x38_0001) => 7,
            _ => return None,
        };
        Some(u8::from(chip.output) << bit)
    }

    pub(super) fn write(self, chip: &mut Serial, memory: &mut [u8], addr: u32, value: u8) {
        let (clock, data) = match (self.wiring, addr) {
            (Wiring::Sega, 0x20_0001) | (Wiring::Acclaim16, 0x20_0000) | (Wiring::Codemasters, 0x30_0000) => {
                (value & 2 != 0, value & 1 != 0)
            }
            (Wiring::Ea, 0x20_0000) => (value & 0x40 != 0, value & 0x80 != 0),
            (Wiring::Acclaim32, 0x20_0000..=0x2F_FFFF) if addr & 1 == 0 => (value & 1 != 0, chip.data),
            (Wiring::Acclaim32, 0x20_0000..=0x2F_FFFF) => (chip.clock, value & 1 != 0),
            _ => return,
        };
        chip.drive(clock, data, memory, self.page);
    }

    // The 32 Mbit board decodes both byte strobes together as a ROM select.
    pub(super) fn select(self, chip: &mut Serial, addr: u32, value: u16) -> bool {
        if self.wiring != Wiring::Acclaim32 || !(0x20_0000..=0x2F_FFFF).contains(&addr) {
            return false;
        }
        chip.rom = value & 1 != 0;
        true
    }
}

#[derive(Clone, Copy, Hash, Serialize, Deserialize)]
enum Phase {
    Idle,
    Control,
    AddressHigh,
    AddressLow,
    Write,
    Read,
}

/// The page latch belongs to the snapshot, not to the battery file. A STOP
/// programs it immediately (no simulated write delay); a repeated START drops it.
#[derive(Clone, Hash, Serialize, Deserialize)]
pub(crate) struct Serial {
    clock: bool,
    data: bool,
    output: bool,
    rom: bool,
    phase: Phase,
    bits: u8,
    shift: u8,
    address: u16,
    pending: u64,
    latch: [[u8; 32]; 2],
}

impl Serial {
    pub(super) fn new(rom: bool) -> Self {
        Self {
            clock: true,
            data: true,
            output: true,
            rom,
            phase: Phase::Idle,
            bits: 0,
            shift: 0,
            address: 0,
            pending: 0,
            latch: [[0; 32]; 2],
        }
    }

    #[cfg(feature = "system")]
    pub(super) fn valid(&self, board: Board) -> bool {
        self.bits <= 9
            && (self.bits != 9 || self.clock)
            && usize::from(self.address) < board.size
            && self.pending.leading_zeros() >= 64 - u32::from(board.page)
    }

    fn drive(&mut self, clock: bool, data: bool, memory: &mut [u8], page: u16) {
        let (was_clock, was_data) = (self.clock, self.data);
        self.clock = clock;
        self.data = data;
        if clock && was_clock && data != was_data {
            if data {
                let base = usize::from(self.address & !(page - 1));
                while self.pending != 0 {
                    let i = self.pending.trailing_zeros() as usize;
                    memory[base + i] = self.latch[i / 32][i % 32];
                    self.pending &= self.pending - 1;
                }
                self.phase = Phase::Idle;
            } else {
                self.phase = Phase::Control;
            }
            self.pending = 0;
            self.shift = 0;
            self.bits = 0;
            self.output = true;
            return;
        }
        if clock == was_clock || matches!(self.phase, Phase::Idle) {
            return;
        }
        if clock {
            // Sample eight data bits and one ACK. Output is held through the high half-cycle.
            self.bits += 1;
            if self.bits < 9 && !matches!(self.phase, Phase::Read) {
                self.shift = (self.shift << 1) | u8::from(data);
            }
            return;
        }
        if self.bits == 9 {
            self.finish_byte(was_data, memory.len(), page);
            self.bits = 0;
            self.shift = 0;
        }
        self.output = match self.phase {
            Phase::Idle => true,
            Phase::Read if self.bits < 8 => memory[usize::from(self.address)] & (0x80 >> self.bits) != 0,
            Phase::Read => true, // release the line for the master's ACK
            Phase::Control if self.bits == 8 => !self.selected(memory.len()),
            _ => self.bits != 8,
        };
    }

    fn selected(&self, size: usize) -> bool {
        // X24C01 uses all seven bits as the address. Larger parts use 1010,
        // followed by grounded device pins or the high bits of the address.
        let blocks = if size > 2048 { 1 } else { size / 256 };
        size == 128 || (0x50..0x50 + blocks).contains(&usize::from(self.shift >> 1))
    }

    fn finish_byte(&mut self, nack: bool, size: usize, page: u16) {
        let byte = u16::from(self.shift);
        let mask = size as u16 - 1;
        self.phase = match self.phase {
            Phase::Control if !self.selected(size) => Phase::Idle,
            Phase::Control if size == 128 => {
                self.address = byte >> 1;
                if byte & 1 == 0 { Phase::Write } else { Phase::Read }
            }
            Phase::Control if byte & 1 != 0 => Phase::Read,
            Phase::Control if size > 2048 => Phase::AddressHigh,
            Phase::Control => {
                self.address = (((byte >> 1) << 8) & mask) | (self.address & 0xFF);
                Phase::AddressLow
            }
            Phase::AddressHigh => {
                self.address = (byte << 8) & mask;
                Phase::AddressLow
            }
            Phase::AddressLow => {
                self.address = (self.address & 0xFF00) | byte;
                Phase::Write
            }
            Phase::Write => {
                let low = page - 1;
                let i = usize::from(self.address & low);
                self.latch[i / 32][i % 32] = self.shift;
                self.pending |= 1 << i;
                self.address = (self.address & !low) | ((self.address + 1) & low);
                Phase::Write
            }
            Phase::Read => {
                self.address = (self.address + 1) & mask;
                if nack { Phase::Idle } else { Phase::Read }
            }
            Phase::Idle => Phase::Idle,
        };
    }
}
