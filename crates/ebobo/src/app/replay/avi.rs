//! AVI 1.0: independent JPEG keyframes interleaved with 40 ms of signed stereo PCM.
//! All sizes are known from the snapshot; stream directly to disk, including the seek index.

use super::{Clip, FPS, PCM_BYTES, RATE};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn export(dir: PathBuf, clip: Clip) -> io::Result<PathBuf> {
    fs::create_dir_all(&dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let path = dir.join(format!("ebobo-{}-{:09}-{}.avi", now.as_secs(), now.subsec_nanos(), std::process::id()));
    let temp = path.with_extension("avi.part");
    let file = File::create_new(&temp)?;
    let result = (|| {
        let mut out = BufWriter::with_capacity(128 * 1024, file);
        write(&mut out, &clip)?;
        out.flush()?;
        drop(out);
        fs::rename(&temp, &path)
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(temp);
        return Err(err);
    }
    Ok(path)
}

fn words(out: &mut impl Write, values: &[u32]) -> io::Result<()> {
    for value in values {
        out.write_all(&value.to_le_bytes())?;
    }
    Ok(())
}

fn chunk(out: &mut impl Write, tag: &[u8; 4], bytes: u32) -> io::Result<()> {
    out.write_all(tag)?;
    words(out, &[bytes])
}

fn padded(size: u32) -> u32 {
    size + (size & 1)
}

fn write(out: &mut impl Write, clip: &Clip) -> io::Result<()> {
    let (w, h) = clip.size;
    let frames = clip.frames.len() as u32;
    let max = clip.frames.iter().map(|f| f.jpeg.len() as u32).max().unwrap();
    let pcm = PCM_BYTES as u32;
    let movi = 4 + clip.frames.iter().map(|f| 16 + padded(f.jpeg.len() as u32) + pcm).sum::<u32>();
    let index = 32 * frames;
    // LIST sizes include the four-byte list type, but exclude the LIST tag and size.
    let video = 4 + 8 + 56 + 8 + 40;
    let audio = 4 + 8 + 56 + 8 + 16;
    let header = 4 + 8 + 56 + 8 + video + 8 + audio;
    chunk(out, b"RIFF", 4 + 8 + header + 8 + movi + 8 + index)?;
    out.write_all(b"AVI ")?;
    chunk(out, b"LIST", header)?;
    out.write_all(b"hdrl")?;
    chunk(out, b"avih", 56)?;
    words(out, &[
        1_000_000 / FPS, (padded(max) + pcm + 16) * FPS, 0, 0x110, frames, 0, 2,
        max.max(pcm), w, h, 0, 0, 0, 0,
    ])?;

    chunk(out, b"LIST", video)?;
    out.write_all(b"strl")?;
    chunk(out, b"strh", 56)?;
    out.write_all(b"vidsMJPG")?;
    words(out, &[0, 0, 0, 1, FPS, 0, frames, max, u32::MAX, 0, 0, w | (h << 16)])?;
    chunk(out, b"strf", 40)?;
    words(out, &[40, w, h, 1 | (24 << 16), u32::from_le_bytes(*b"MJPG"), w * h * 3, 0, 0, 0, 0])?;

    chunk(out, b"LIST", audio)?;
    out.write_all(b"strl")?;
    chunk(out, b"strh", 56)?;
    out.write_all(b"auds")?;
    words(out, &[0, 0, 0, 0, 4, RATE * 4, 0, frames * pcm / 4, pcm, u32::MAX, 4, 0, 0])?;
    chunk(out, b"strf", 16)?;
    words(out, &[1 | (2 << 16), RATE, RATE * 4, 4 | (16 << 16)])?;

    chunk(out, b"LIST", movi)?;
    out.write_all(b"movi")?;
    for frame in &clip.frames {
        chunk(out, b"00dc", frame.jpeg.len() as u32)?;
        out.write_all(&frame.jpeg)?;
        if frame.jpeg.len() % 2 != 0 {
            out.write_all(&[0])?;
        }
        chunk(out, b"01wb", pcm)?;
        out.write_all(&frame.pcm[..])?;
    }
    chunk(out, b"idx1", index)?;
    let mut offset = 4;
    for frame in &clip.frames {
        let len = frame.jpeg.len() as u32;
        out.write_all(b"00dc")?;
        words(out, &[0x10, offset, len])?;
        offset += 8 + padded(len);
        out.write_all(b"01wb")?;
        words(out, &[0x10, offset, pcm])?;
        offset += 8 + pcm;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Frame;
    use std::sync::Arc;

    #[test]
    fn index_seeks_to_both_streams_with_odd_sized_video() {
        let clip = Clip {
            size: (256, 240),
            frames: [3, 4].into_iter().map(|n| Frame {
                jpeg: vec![42; n].into(),
                pcm: Arc::new([7; PCM_BYTES]),
            }).collect(),
        };
        let mut bytes = vec![];
        write(&mut bytes, &clip).unwrap();
        let number = |i| u32::from_le_bytes(bytes[i..i+4].try_into().unwrap()) as usize;
        assert_eq!(number(4) + 8, bytes.len());
        let movi = 20 + number(16) + 8;
        assert_eq!(&bytes[movi..movi+4], b"movi");
        let index = movi + number(movi - 4);
        assert_eq!(&bytes[index..index+4], b"idx1");
        for (i, len) in [3, PCM_BYTES, 4, PCM_BYTES].into_iter().enumerate() {
            let entry = index + 8 + i * 16;
            let pos = movi + number(entry + 8);
            assert_eq!(pos % 2, 0);
            assert_eq!(&bytes[pos..pos+4], &bytes[entry..entry+4]);
            assert_eq!(number(pos + 4), len);
            assert_eq!(number(entry + 12), len);
            assert_eq!(bytes[pos+8], if i % 2 == 0 { 42 } else { 7 });
        }
    }
}
