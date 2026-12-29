//! SDL audio output with adaptive buffering and clock drift control.

use sdl2::audio::{AudioQueue, AudioSpecDesired};

const CHANNELS: usize = 2;
const BASE_MS: f64 = 25.0;
const MAX_MS: f64 = 55.0;
const MAX_ADJUST: f64 = 0.005;

struct Buffering {
    target_ms: f64,
    hold_ms: f64,
    error_ms: f64,
    playing: bool,
}

impl Buffering {
    fn new() -> Self {
        Self {
            target_ms: BASE_MS,
            hold_ms: 0.0,
            error_ms: 0.0,
            playing: false,
        }
    }

    /// Observe one nonempty submission. Return true to discard the SDL backlog.
    fn observe(&mut self, queued_ms: f64, incoming_ms: f64) -> bool {
        // Allow a full extra video frame of scheduler jitter. Beyond that, rate
        // correction alone would leave the sound behind the picture for seconds.
        let stale = queued_ms + incoming_ms > self.target_ms + 32.0;
        if self.playing && queued_ms == 0.0 {
            self.target_ms = (self.target_ms + 10.0).min(MAX_MS);
            self.hold_ms = 2000.0;
            self.playing = false;
        }
        if stale || !self.playing {
            self.playing = false;
            self.error_ms = 0.0;
            return stale;
        }

        // Count actual audio, not video ticks (PAL, NTSC and netplay differ).
        // After two stable seconds give back 2 ms per second, slower than the
        // resampler can drain the surplus even with some device clock skew.
        let held = incoming_ms.min(self.hold_ms);
        self.hold_ms -= held;
        self.target_ms = (self.target_ms - (incoming_ms - held) * 0.002).max(BASE_MS);

        // Each frame arrives in a burst. The pre-push trough alone understates
        // average queue depth by half a frame. Smooth SDL callback granularity.
        let error = self.target_ms - (queued_ms + incoming_ms * 0.5);
        self.error_ms += (error - self.error_ms) * 0.125;
        false
    }

    fn start_if_ready(&mut self, buffered_ms: f64) -> bool {
        if self.playing || buffered_ms < self.target_ms {
            return false;
        }
        self.playing = true;
        true
    }

    fn rate_factor(&self) -> f64 {
        1.0 + (self.error_ms * 0.0005).clamp(-MAX_ADJUST, MAX_ADJUST)
    }

    /// Keep the newest stereo pairs even when a catch-up batch alone is stale.
    fn recent<'a>(&self, samples: &'a [f32], rate: f64) -> &'a [f32] {
        let frames = ((self.target_ms + 10.0) * rate / 1000.0) as usize;
        &samples[samples.len().saturating_sub(frames * CHANNELS)..]
    }
}

/// SDL audio queue: 48 kHz stereo f32, interleaved left/right.
pub struct Audio {
    queue: AudioQueue<f32>,
    rate: f64,
    volume: f32,
    paused: bool,
    buffering: Buffering,
    buf: Vec<f32>,
}

impl Audio {
    pub fn new(sdl: &sdl2::Sdl) -> Result<Audio, String> {
        let audio = sdl.audio()?;
        let desired = AudioSpecDesired {
            freq: Some(48_000),
            channels: Some(CHANNELS as u8),
            samples: Some(256),
        };
        let queue: AudioQueue<f32> = audio.open_queue(None, &desired)?;
        let rate = queue.spec().freq as f64;
        Ok(Audio {
            queue,
            rate,
            volume: 1.0,
            paused: false,
            buffering: Buffering::new(),
            buf: Vec::new(),
        })
    }

    /// Device sample rate in frames per second (what the core should produce, before `rate_factor`).
    pub fn sample_rate(&self) -> f64 {
        self.rate
    }

    /// Queues interleaved stereo pairs. Only a drained queue triggers rebuffering:
    /// a short but nonempty queue can still play continuously with this batch.
    pub fn push(&mut self, samples: &[f32]) {
        if self.paused || samples.is_empty() {
            return;
        }
        let ms_per_sample = 1000.0 / (self.rate * CHANNELS as f64);
        let queued = self.queue.size() as usize / std::mem::size_of::<f32>();
        let was_playing = self.buffering.playing;
        let stale = self.buffering.observe(
            queued as f64 * ms_per_sample,
            samples.len() as f64 * ms_per_sample,
        );
        if was_playing && !self.buffering.playing {
            self.queue.pause();
        }
        let samples = if stale {
            self.queue.clear();
            self.buffering.recent(samples, self.rate)
        } else {
            samples
        };
        let v = self.volume;
        let output = if v == 1.0 {
            samples
        } else {
            self.buf.clear();
            self.buf.extend(samples.iter().map(|s| s * v));
            self.buf.as_slice()
        };
        if self.queue.queue_audio(output).is_err() {
            self.clear();
            return;
        }
        let buffered = samples.len() + if stale { 0 } else { queued };
        if self.buffering.start_if_ready(buffered as f64 * ms_per_sample) {
            self.queue.resume();
        }
    }

    /// Multiplier for the core's next sample rate, limited to ±0.5%.
    pub fn rate_factor(&self) -> f64 {
        self.buffering.rate_factor()
    }

    /// Drops queued audio and drift history (pause, load state, leaving a game).
    pub fn clear(&mut self) {
        self.queue.pause();
        self.queue.clear();
        self.buffering = Buffering::new();
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.clear();
        }
    }

    /// 0.0-1.0.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_drift_tracks_both_clock_directions_with_quantized_callbacks() {
        for fps in [50.0, 60.0] {
            for skew in [-0.0015, 0.0015] {
                let mut control = Buffering::new();
                let mut queued = 0.0;
                let mut pending = 0.0;
                let mut sum = 0.0;
                for tick in 0..1200 {
                    let factor = control.rate_factor();
                    assert!((0.995..=1.005).contains(&factor));
                    let incoming = 1000.0 / fps * factor;
                    let running = control.playing;
                    assert!(!control.observe(queued, incoming));
                    assert!(!running || control.playing, "underrun at {tick}");
                    if tick >= 900 {
                        sum += queued + incoming * 0.5;
                    }
                    queued += incoming;
                    control.start_if_ready(queued);
                    if control.playing {
                        pending += 48_000.0 / fps * (1.0 + skew);
                        let callbacks = (pending / 256.0_f64).floor();
                        pending -= callbacks * 256.0;
                        queued = (queued - callbacks * 256.0 / 48.0).max(0.0);
                    }
                }
                assert!((20.0..=30.0).contains(&(sum / 300.0)));
            }
        }
    }

    #[test]
    fn audio_starvation_raises_once_per_outage_and_recovers_gradually() {
        let mut control = Buffering::new();
        assert!(control.start_if_ready(32.0));
        for expected in [35.0, 45.0, 55.0, 55.0] {
            assert!(!control.observe(1.0, 16.0));
            assert!(control.playing);
            assert!(!control.observe(0.0, 16.0));
            assert!(!control.playing);
            assert!(!control.observe(0.0, 16.0));
            assert_eq!(control.target_ms, expected);
            assert_eq!(control.rate_factor(), 1.0);
            assert!(!control.start_if_ready(32.0));
            assert!(control.start_if_ready(expected));
        }
        for _ in 0..100 {
            assert!(!control.observe(45.0, 20.0));
        }
        assert_eq!(control.target_ms, 55.0);
        for _ in 0..50 {
            assert!(!control.observe(45.0, 20.0));
        }
        assert!((control.target_ms - 53.0).abs() < 1e-8);
        assert!(control.rate_factor() < 1.0);
        for _ in 0..800 {
            assert!(!control.observe(control.target_ms - 10.0, 20.0));
        }
        assert_eq!(control.target_ms, BASE_MS);
    }

    #[test]
    fn audio_catch_up_drops_backlog_and_keeps_newest_stereo_pairs() {
        let mut control = Buffering::new();
        assert!(control.start_if_ready(42.0));
        assert!(control.observe(42.0, 20.0));
        assert!(!control.playing);
        assert!(control.observe(0.0, 100.0));
        let samples: Vec<_> = (0..9600).map(|i| i as f32).collect();
        let recent = control.recent(&samples, 48_000.0);
        assert_eq!(recent, &samples[6240..]);
    }
}
