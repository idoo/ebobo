//! Record the picture the player actually saw (not re-simulated rollback frames), before
//! overlays. Neither playback nor export touches the emulator, its save states or netplay.

mod avi;

use jpeg_encoder::{ColorType, Encoder};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const FPS: u32 = 25;
const PERIOD: Duration = Duration::from_millis(1000 / FPS as u64);
const HISTORY: usize = FPS as usize * 30;
const RATE: u32 = 48_000;
const PCM_BYTES: usize = (RATE / FPS) as usize * 4;
// Even independent snapshots for export + playback + new capture fit in 87 MB of payload.
const JPEG_LIMIT: usize = 30 * 1024;
const IN_FLIGHT: usize = 3;

type Size = (u32, u32);
type Sound = Arc<[u8; PCM_BYTES]>;
type Picture = Arc<[u8]>;
type Export = Result<PathBuf, String>;

struct Frame {
    jpeg: Picture,
    pcm: Sound,
}

struct Clip {
    size: Size,
    frames: Vec<Frame>,
}

struct Playback {
    clip: Clip,
    start: Instant,
    shown: Option<usize>,
    rgba: Vec<u8>,
}

struct Raw {
    id: u64,
    source: Size,
    target: Size,
    rgba: Arc<Vec<u8>>,
}

// There are exactly IN_FLIGHT buffers, counting both channels and the one being encoded.
// A slow compressor drops pictures instead of delaying the game or growing the work queue.
struct Worker {
    tx: mpsc::Sender<Raw>,
    rx: mpsc::Receiver<(Raw, Result<Picture, String>)>,
    free: Vec<Arc<Vec<u8>>>,
    // Share the last accepted input even while the encoder is reading it.
    latest: Option<(Size, Arc<Vec<u8>>)>,
}

impl Worker {
    fn new() -> Result<Self, String> {
        let (tx, input) = mpsc::channel::<Raw>();
        let (output, rx) = mpsc::channel();
        thread::Builder::new().name("clip-encoder".into()).spawn(move || {
            let mut scaled = Vec::new();
            let mut jpeg = Vec::new();
            for raw in input {
                let result = encode(&raw, &mut scaled, &mut jpeg);
                if output.send((raw, result)).is_err() {
                    break;
                }
            }
        }).map_err(|e| e.to_string())?;
        let free = (0..IN_FLIGHT).map(|_| Arc::new(Vec::new())).collect();
        Ok(Self { tx, rx, free, latest: None })
    }
}

fn encode(raw: &Raw, scaled: &mut Vec<u8>, jpeg: &mut Vec<u8>) -> Result<Picture, String> {
    let (w, h) = raw.target;
    let pixels = if raw.source == raw.target {
        raw.rgba.as_slice()
    } else {
        // Mega Drive games can switch resolution (including 480-line interlace) mid-clip.
        let (sw, sh) = raw.source;
        scaled.clear();
        for y in 0..h {
            let row = (y * sh / h) * sw;
            for x in 0..w {
                let i = ((row + x * sw / w) * 4) as usize;
                scaled.extend_from_slice(&raw.rgba[i..i + 4]);
            }
        }
        scaled.as_slice()
    };
    for quality in [88, 65, 35, 10, 1] {
        jpeg.clear();
        Encoder::new(&mut *jpeg, quality)
            .encode(pixels, w as u16, h as u16, ColorType::Rgba)
            .map_err(|e| e.to_string())?;
        if jpeg.len() <= JPEG_LIMIT {
            return Ok(Arc::from(jpeg.as_slice()));
        }
    }
    Err("Frame too large for replay".into())
}

#[derive(Default)]
struct History {
    // IDs never restart: replies from before reset must not enter the next game.
    next: u64,
    size: Size,
    slots: VecDeque<(Option<Picture>, Sound)>,
    previous: Option<Picture>,
}

impl History {
    fn append(&mut self, pcm: Sound) -> u64 {
        if self.slots.len() == HISTORY {
            let (picture, _) = self.slots.pop_front().unwrap();
            self.previous = picture.or_else(|| self.previous.take());
        }
        self.slots.push_back((None, pcm));
        self.next += 1;
        self.next - 1
    }

    fn complete(&mut self, id: u64, picture: Picture) {
        if let Some(i) = self.slots.len().checked_sub((self.next - id) as usize) {
            self.slots[i].0 = Some(picture);
        }
    }

    fn snapshot(&self) -> Option<Clip> {
        let mut last = self.previous.as_ref().or_else(|| self.slots.iter().find_map(|s| s.0.as_ref()))?;
        let frames = self.slots.iter().map(|(picture, pcm)| {
            if let Some(picture) = picture {
                last = picture;
            }
            Frame { jpeg: last.clone(), pcm: pcm.clone() }
        }).collect();
        Some(Clip { size: self.size, frames })
    }
}

#[derive(Default)]
pub(super) struct Replay {
    worker: Option<Worker>,
    error: Option<String>,
    history: History,
    last: Option<Instant>,
    elapsed: Duration,
    samples: VecDeque<i16>,
    playback: Option<Playback>,
    export: Option<JoinHandle<Export>>,
}

impl Replay {
    pub(super) fn reset(&mut self) {
        self.stop();
        self.history.slots.clear();
        self.history.previous = None;
        self.history.size = (0, 0);
        if let Some(worker) = &mut self.worker {
            worker.latest = None;
        }
        self.elapsed = Duration::ZERO;
        self.samples.clear();
        self.error = None;
    }

    pub(super) fn pause(&mut self) {
        self.last = None;
    }

    fn collect(&mut self) {
        let Some(worker) = &mut self.worker else { return };
        loop {
            let (raw, result) = match worker.rx.try_recv() {
                Ok(reply) => reply,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.error = Some("Replay encoder stopped".into());
                    return;
                }
            };
            // Ignore failures from before reset, and retry a static picture if its
            // original slot aged out while the encoder was stalled.
            let expired = self.history.next - raw.id > self.history.slots.len() as u64;
            if expired && worker.latest.as_ref().is_some_and(|(_, buf)| Arc::ptr_eq(buf, &raw.rgba)) {
                worker.latest = None;
            }
            worker.free.push(raw.rgba);
            if expired {
                continue;
            }
            match result {
                Ok(picture) => self.history.complete(raw.id, picture),
                Err(err) => self.error = Some(err),
            }
        }
    }

    pub(super) fn capture(&mut self, rgba: &[u8], w: u32, h: u32, samples: &[f32]) {
        self.capture_at(Instant::now(), rgba, (w, h), samples);
    }

    fn capture_at(&mut self, now: Instant, rgba: &[u8], source: Size, samples: &[f32]) {
        if self.error.is_some() {
            return;
        }
        let Some(last) = self.last.replace(now) else { return };
        // Ignore time asleep. During ordinary hitches preserve elapsed time, repeating the
        // previous picture for missed ticks, without catching up on a stack of encodes.
        let gap = now.duration_since(last);
        let resumed = gap > Duration::from_millis(250);
        if resumed {
            self.elapsed = PERIOD;
            self.samples.clear();
        } else {
            self.elapsed += gap;
        }
        // Keep stereo pairs together. Trim before extending, retaining at most two ticks.
        let samples = &samples[..samples.len() & !1];
        let limit = if resumed { PCM_BYTES / 2 } else { PCM_BYTES };
        let recent = &samples[samples.len().saturating_sub(limit)..];
        let excess = (self.samples.len() + recent.len()).saturating_sub(PCM_BYTES);
        self.samples.drain(..excess);
        self.samples.extend(recent.iter().map(|v| (v * 32768.0) as i16));
        if self.elapsed < PERIOD {
            return;
        }
        self.collect();
        if self.error.is_some() {
            return;
        }
        if self.worker.is_none() {
            match Worker::new() {
                Ok(worker) => self.worker = Some(worker),
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            }
        }
        if self.history.size == (0, 0) {
            self.history.size = (source.0, source.1.min(240));
        }
        let id = loop {
            self.elapsed -= PERIOD;
            let mut pcm = [0; PCM_BYTES];
            let count = self.samples.len().min(PCM_BYTES / 2);
            for (dst, sample) in pcm.chunks_exact_mut(2).zip(self.samples.drain(..count)) {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
            let id = self.history.append(Arc::new(pcm));
            if self.elapsed < PERIOD {
                break id;
            }
        };
        let worker = self.worker.as_mut().unwrap();
        let rgba = &rgba[..(source.0 * source.1 * 4) as usize];
        if worker.free.is_empty() || worker.latest.as_ref().is_some_and(|(size, last)| {
            *size == source && last.as_slice() == rgba
        }) {
            return;
        }
        let mut buf = worker.free.pop().unwrap();
        worker.latest = None;
        let pixels = Arc::make_mut(&mut buf);
        pixels.clear();
        pixels.extend_from_slice(rgba);
        worker.latest = Some((source, buf.clone()));
        if worker.tx.send(Raw { id, source, target: self.history.size, rgba: buf }).is_err() {
            self.worker = None;
            self.error = Some("Replay encoder stopped".into());
        }
    }

    pub(super) fn save(&mut self, dir: PathBuf) -> Result<(), String> {
        if self.export.is_some() {
            return Err("Already saving a clip".into());
        }
        self.collect();
        let clip = self.history.snapshot().ok_or_else(|| self.error.clone().unwrap_or_else(|| "No replay yet".into()))?;
        self.export = Some(thread::Builder::new().name("clip-export".into())
            .spawn(move || avi::export(dir, clip).map_err(|e| e.to_string()))
            .map_err(|e| e.to_string())?);
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Option<Export> {
        if !self.export.as_ref()?.is_finished() {
            return None;
        }
        Some(self.export.take()?.join().unwrap_or_else(|_| Err("Clip export stopped".into())))
    }

    pub(super) fn play(&mut self) -> bool {
        self.collect();
        let Some(clip) = self.history.snapshot() else { return false };
        self.pause();
        self.playback = Some(Playback { clip, start: Instant::now(), shown: None, rgba: Vec::new() });
        true
    }

    pub(super) fn stop(&mut self) {
        self.playback = None;
        self.pause();
    }

    pub(super) fn is_playing(&self) -> bool {
        self.playback.is_some()
    }

    pub(super) fn preview(&mut self) -> Option<(&[u8], u32, u32)> {
        self.preview_at(Instant::now())
    }

    fn preview_at(&mut self, now: Instant) -> Option<(&[u8], u32, u32)> {
        let playback = self.playback.as_ref()?;
        let index = (now.duration_since(playback.start).as_millis() / PERIOD.as_millis()) as usize;
        if index >= playback.clip.frames.len() {
            self.stop();
            return None;
        }
        let playback = self.playback.as_mut()?;
        let jpeg = &playback.clip.frames[index].jpeg;
        if !playback.shown.is_some_and(|shown| Arc::ptr_eq(&playback.clip.frames[shown].jpeg, jpeg)) {
            let mut decoder = jpeg_decoder::Decoder::new(jpeg.as_ref());
            let rgb = decoder.decode().ok()?;
            playback.rgba.clear();
            for pixel in rgb.chunks_exact(3) {
                playback.rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            playback.shown = Some(index);
        }
        let (w, h) = playback.clip.size;
        Some((&playback.rgba, w, h))
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        // Game changes use reset(), never Drop. Wait only when the application is exiting.
        if let Some(task) = self.export.take() {
            match task.join() {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => eprintln!("ebobo: clip export: {err}"),
                Err(_) => eprintln!("ebobo: clip export stopped"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(color: [u8; 4]) -> Picture {
        let raw = Raw { id: 0, source: (16, 16), target: (16, 16), rgba: Arc::new(color.repeat(256)) };
        encode(&raw, &mut Vec::new(), &mut Vec::new()).unwrap()
    }

    #[test]
    fn static_input_shares_pending_picture_but_not_sound_or_resolution() {
        let (tx, input) = mpsc::channel();
        let (output, rx) = mpsc::channel();
        let free = (0..IN_FLIGHT).map(|_| Arc::new(Vec::new())).collect();
        let mut replay = Replay::default();
        let _ = replay.worker.insert(Worker { tx, rx, free, latest: None });
        let start = Instant::now();
        let pixels = [17; 8];
        replay.capture_at(start, &pixels, (2, 1), &[]);
        replay.capture_at(start + PERIOD, &pixels, (2, 1), &[0.5, -0.5]);
        replay.capture_at(start + PERIOD * 2, &pixels, (2, 1), &[-0.5, 0.5]);
        let raw = input.try_recv().unwrap();
        assert!(input.try_recv().is_err());
        output.send((raw, Ok(Arc::from([1u8])))).unwrap();
        replay.capture_at(start + PERIOD * 3, &pixels, (2, 1), &[]);
        assert!(input.try_recv().is_err());
        let clip = replay.history.snapshot().unwrap();
        assert!(Arc::ptr_eq(&clip.frames[0].jpeg, &clip.frames[2].jpeg));
        assert_eq!(&clip.frames[0].pcm[..4], &[0, 64, 0, 192]);
        assert_eq!(&clip.frames[1].pcm[..4], &[0, 192, 0, 64]);
        replay.capture_at(start + PERIOD * 4, &pixels, (1, 2), &[]);
        let old = input.try_recv().unwrap();
        replay.reset();
        output.send((old, Err("old game".into()))).unwrap();
        replay.capture_at(start + PERIOD * 5, &pixels, (1, 2), &[]);
        replay.capture_at(start + PERIOD * 6, &pixels, (1, 2), &[]);
        assert_eq!(input.try_recv().unwrap().target, (1, 2));
        drop(output);
        replay.capture_at(start + PERIOD * 7, &pixels, (1, 2), &[]);
        assert!(replay.error.is_some());
        assert!(replay.worker.is_none());
    }

    #[test]
    fn sleep_discards_stale_audio_without_losing_short_hitch_ticks() {
        let mut replay = Replay::default();
        let start = Instant::now();
        let pixels = [0; 4];
        replay.capture_at(start, &pixels, (1, 1), &[]);
        let mut samples = vec![0.5; PCM_BYTES];
        samples[PCM_BYTES / 2..].fill(-0.5);
        replay.capture_at(start + PERIOD * 2, &pixels, (1, 1), &samples);
        assert_eq!(replay.history.slots[0].1[1], 64);
        assert_eq!(replay.history.slots[1].1[1], 192);
        replay.capture_at(start + PERIOD * 2 + PERIOD / 2, &pixels, (1, 1), &[0.5, 0.5]);
        let wake = start + Duration::from_secs(60);
        replay.capture_at(wake, &pixels, (1, 1), &samples);
        assert_eq!(replay.history.slots.len(), 3);
        assert_eq!(replay.history.slots[2].1[1], 192);
        replay.capture_at(wake + PERIOD, &pixels, (1, 1), &[]);
        assert_eq!(replay.history.slots[3].1[1], 0);
    }

    #[test]
    fn dropping_pictures_keeps_thirty_seconds_and_does_not_shift_sound() {
        let mut history = History::default();
        let silence = Arc::new([0; PCM_BYTES]);
        let id = history.append(silence.clone());
        history.complete(id, Arc::from([1u8]));
        history.append(Arc::new([42; PCM_BYTES]));
        for _ in 1..HISTORY {
            history.append(silence.clone());
        }
        let snapshot = history.snapshot().unwrap();
        assert_eq!(snapshot.frames.len() as u32 * PERIOD, Duration::from_secs(30));
        assert_eq!(snapshot.frames[0].pcm[0], 42);
        assert_eq!(snapshot.frames[0].jpeg[0], 1);
        assert_eq!(snapshot.frames[1].pcm[0], 0);
    }

    #[test]
    fn playback_is_frozen_at_request_and_uses_its_own_clock() {
        let mut replay = Replay::default();
        replay.history.size = (16, 16);
        let silence = Arc::new([0; PCM_BYTES]);
        let first = replay.history.append(silence.clone());
        replay.history.complete(first, solid([255, 0, 0, 255]));
        let second = replay.history.append(silence.clone());
        replay.history.complete(second, solid([0, 255, 0, 255]));
        assert!(replay.play());
        let start = replay.playback.as_ref().unwrap().start;
        replay.history.complete(second, solid([0, 0, 255, 255]));
        replay.pause();
        let (rgba, w, h) = replay.preview_at(start).unwrap();
        assert_eq!((w, h), (16, 16));
        assert!(rgba[0] > 240 && rgba[1] < 10 && rgba[3] == 255);
        let (rgba, _, _) = replay.preview_at(start + PERIOD).unwrap();
        assert!(rgba[1] > 240 && rgba[2] < 10);
        assert!(replay.preview_at(start + PERIOD * 2).is_none());
        assert!(!replay.is_playing());
        replay.reset();
        replay.history.append(silence);
        replay.history.complete(second, solid([0, 0, 255, 255]));
        assert!(!replay.play(), "an old encoder reply leaked into the next game");
    }

    #[test]
    fn capture_saves_stereo_and_flushes_on_exit_even_after_game_change() {
        let mut replay = Replay::default();
        let start = Instant::now();
        let rgba = [8, 24, 200, 255].repeat(16 * 32);
        replay.capture_at(start, &rgba, (16, 32), &[]);
        replay.pause();
        let resumed = start + Duration::from_secs(60);
        replay.capture_at(resumed, &rgba, (16, 32), &[]);
        replay.capture_at(resumed + PERIOD, &rgba, (16, 32), &[0.5, -0.5]);
        let worker = replay.worker.as_ref().unwrap();
        let (raw, picture) = worker.rx.recv_timeout(Duration::from_secs(3)).unwrap();
        replay.history.complete(raw.id, picture.unwrap());
        assert_eq!(replay.history.slots.len(), 1);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ebobo-clip-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        replay.save(dir.clone()).unwrap();
        replay.reset();
        drop(replay);
        let path = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert_eq!(path.extension().unwrap(), "avi");
        let avi = std::fs::read(&path).unwrap();
        let offset = avi.windows(4).position(|w| w == b"01wb").unwrap() + 8;
        assert_eq!(&avi[offset..offset + 6], &[0, 64, 0, 192, 0, 0]);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
