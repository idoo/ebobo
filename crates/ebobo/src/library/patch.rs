//! Sidecars operate on file bytes, before console identification (including any NES header).

use super::{MAX_ROM_BYTES, RomFileError};
use ebobo_console::crc32;

const MAX: usize = MAX_ROM_BYTES as usize;
type Result<T, E = RomFileError> = std::result::Result<T, E>;

fn invalid() -> RomFileError {
    RomFileError::Read("invalid or truncated ROM patch".into())
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = data.split_at_checked(n).ok_or_else(invalid)?;
    *data = rest;
    Ok(bytes)
}

fn be16(data: &mut &[u8]) -> Result<usize> {
    let b = take(data, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn be24(b: &[u8]) -> usize {
    u32::from_be_bytes([0, b[0], b[1], b[2]]) as usize
}

/// IPS carries no source or target checksum. The caller requires an unambiguous
/// filename match and validates the resulting cartridge; never guess header offsets.
pub(super) fn ips(mut image: Vec<u8>, mut data: &[u8]) -> Result<Vec<u8>> {
    if take(&mut data, 5)? != b"PATCH" {
        return Err(invalid());
    }
    // Bound repeated overlapping RLE writes as well as output size.
    let mut budget = 4 * MAX;
    loop {
        let address = take(&mut data, 3)?;
        if address == b"EOF" {
            match data.len() {
                0 => (),
                3 if be24(data) <= MAX => image.resize(be24(data), 0),
                3 => return Err(RomFileError::TooLarge),
                _ => return Err(invalid()),
            }
            return Ok(image);
        }
        let start = be24(address);
        let size = be16(&mut data)?;
        let len = if size == 0 { be16(&mut data)? } else { size };
        if len == 0 {
            return Err(invalid());
        }
        let end = start + len;
        if end > MAX {
            return Err(RomFileError::TooLarge);
        }
        budget = budget.checked_sub(len).ok_or_else(invalid)?;
        if end > image.len() {
            image.resize(end, 0);
        }
        if size == 0 {
            image[start..end].fill(take(&mut data, 1)?[0]);
        } else {
            image[start..end].copy_from_slice(take(&mut data, len)?);
        }
    }
}

// BPS adds one unit of the next place value after each continuation byte.
fn number(data: &mut &[u8]) -> Result<usize> {
    let (mut value, mut scale) = (0usize, 1usize);
    loop {
        let b = take(data, 1)?[0];
        let digit = scale.checked_mul((b & 127) as usize).ok_or_else(invalid)?;
        value = value.checked_add(digit).ok_or_else(invalid)?;
        if b & 128 != 0 {
            return Ok(value);
        }
        scale = scale.checked_mul(128).ok_or_else(invalid)?;
        value = value.checked_add(scale).ok_or_else(invalid)?;
    }
}

fn relative(cursor: usize, data: &mut &[u8]) -> Result<usize> {
    let offset = number(data)?;
    if offset & 1 == 0 { cursor.checked_add(offset >> 1) } else { cursor.checked_sub(offset >> 1) }.ok_or_else(invalid)
}

fn check(bytes: &[u8], expected: &[u8], what: &str) -> Result<()> {
    if crc32(&[bytes]).to_le_bytes() != expected {
        return Err(RomFileError::Read(format!("BPS {what} CRC mismatch")));
    }
    Ok(())
}

pub(super) fn bps(source: &[u8], patch: &[u8]) -> Result<Vec<u8>> {
    if patch.len() < 19 || !patch.starts_with(b"BPS1") {
        return Err(invalid());
    }
    let (body, footer) = patch.split_at(patch.len() - 12);
    check(&patch[..patch.len() - 4], &footer[8..], "patch")?;
    let mut data = &body[4..];
    if number(&mut data)? != source.len() {
        return Err(RomFileError::Read("BPS source size mismatch".into()));
    }
    check(source, &footer[..4], "source")?;
    let size = number(&mut data)?;
    if size > MAX {
        return Err(RomFileError::TooLarge);
    }
    let metadata = number(&mut data)?;
    take(&mut data, metadata)?;
    let mut target = Vec::with_capacity(size);
    let (mut src, mut dst) = (0, 0);
    while !data.is_empty() {
        let command = number(&mut data)?;
        let len = (command >> 2) + 1;
        let pos = target.len();
        if len > size - pos {
            return Err(invalid());
        }
        match command & 3 {
            0 => target.extend_from_slice(source.get(pos..pos + len).ok_or_else(invalid)?),
            1 => target.extend_from_slice(take(&mut data, len)?),
            2 => {
                let start = relative(src, &mut data)?;
                src = start.checked_add(len).ok_or_else(invalid)?;
                target.extend_from_slice(source.get(start..src).ok_or_else(invalid)?);
            }
            _ => {
                let start = relative(dst, &mut data)?;
                if start >= pos {
                    return Err(invalid());
                }
                // Target copies can read bytes produced by this very command.
                dst = start + len;
                for i in start..dst {
                    target.push(target[i]);
                }
            }
        }
    }
    if target.len() != size {
        return Err(invalid());
    }
    check(&target, &footer[4..8], "target")?;
    Ok(target)
}
