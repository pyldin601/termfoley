//! Long-running audio engine: synthesizes tick samples once, then plays them from a
//! dedicated thread while the wrapped program produces output.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, nz};

const SAMPLE_RATE: u32 = 48_000;
const VARIANTS: usize = 8;
/// Shortest gap between two ticks (~20 ticks/s at full speed, before jitter).
const BASE_INTERVAL_MS: u64 = 50;
const JITTER_MS: u64 = 14;

/// Output arriving this soon after a keystroke is treated as the echo of the
/// user's own typing (and the input box redraw) and stays silent.
const INPUT_ECHO_MS: u64 = 150;

/// Shared state between the input and output threads and the audio thread.
#[derive(Clone)]
pub struct Activity {
  chars: Arc<AtomicUsize>,
  stop: Arc<AtomicBool>,
  started: Instant,
  /// Milliseconds since `started` of the last keystroke, plus one; 0 means none yet.
  last_input: Arc<AtomicU64>,
}

impl Activity {
  pub fn new() -> Self {
    Activity {
      chars: Arc::new(AtomicUsize::new(0)),
      stop: Arc::new(AtomicBool::new(false)),
      started: Instant::now(),
      last_input: Arc::new(AtomicU64::new(0)),
    }
  }

  fn now_ms(&self) -> u64 {
    self.started.elapsed().as_millis() as u64
  }

  /// Records that the user just typed something.
  pub fn input(&self) {
    self.last_input.store(self.now_ms() + 1, Ordering::Relaxed);
  }

  /// Records `n` newly printed characters, unless they are likely an input echo.
  pub fn add(&self, n: usize) {
    if n == 0 {
      return;
    }
    let last = self.last_input.load(Ordering::Relaxed);
    if last != 0 && self.now_ms() + 1 - last < INPUT_ECHO_MS {
      return;
    }
    self.chars.fetch_add(n, Ordering::Relaxed);
  }

  pub fn stop(&self) {
    self.stop.store(true, Ordering::Relaxed);
  }
}

/// Tiny xorshift PRNG: enough for audio jitter, no extra dependency.
struct Rng(u64);

impl Rng {
  fn seeded() -> Self {
    let seed = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map(|d| d.as_nanos() as u64)
      .unwrap_or(0x9E37_79B9_7F4A_7C15);
    Rng(seed | 1)
  }

  fn next_u64(&mut self) -> u64 {
    let mut x = self.0;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    self.0 = x;
    x
  }

  /// Uniform float in [0, 1).
  fn unit(&mut self) -> f32 {
    (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
  }
}

/// The built-in sound styles. All are synthesized at startup; nothing is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
  /// Short pure-tone beeps at random pitches, like a film computer printing a readout.
  Blip,
  /// A low mechanical clack, like a teleprinter.
  Teletype,
  /// A dry high click.
  Click,
}

impl Sound {
  pub const NAMES: &'static str = "blip, teletype, click";

  pub fn parse(name: &str) -> Option<Sound> {
    match name {
      "blip" => Some(Sound::Blip),
      "teletype" => Some(Sound::Teletype),
      "click" => Some(Sound::Click),
      _ => None,
    }
  }

  fn variants(self, rng: &mut Rng) -> Vec<Vec<f32>> {
    match self {
      // Pure tones in the 4-6 kHz "data chatter" range of classic sci-fi consoles, at
      // unrelated pitches with mixed lengths, so a stream reads as busy computation.
      Sound::Blip => [4270.0, 4450.0, 4640.0, 4970.0, 5340.0, 5670.0]
        .iter()
        .flat_map(|&f| [synth_blip(f, 14.0 + rng.unit() * 8.0), synth_blip(f, 28.0 + rng.unit() * 14.0)])
        .collect(),
      Sound::Teletype => (0..VARIANTS)
        .map(|_| {
          let (freq, len_ms) = (900.0 + rng.unit() * 500.0, 22.0 + rng.unit() * 8.0);
          synth_noise_hit(rng, freq, 3.0, len_ms, 160.0, 0.6)
        })
        .collect(),
      Sound::Click => (0..VARIANTS)
        .map(|_| {
          let (freq, len_ms) = (2400.0 + rng.unit() * 1600.0, 9.0 + rng.unit() * 6.0);
          synth_noise_hit(rng, freq, 6.0, len_ms, 0.0, 0.0)
        })
        .collect(),
    }
  }
}

/// A gated beep: a pure sine with a fast attack, flat sustain and short release, so it
/// reads as an electronic "bip".
fn synth_blip(freq: f32, len_ms: f32) -> Vec<f32> {
  let sr = SAMPLE_RATE as f32;
  let len = (sr * len_ms / 1000.0) as usize;
  let attack = sr * 0.001;
  let release = sr * 0.005;
  let tau = 2.0 * std::f32::consts::PI;
  (0..len)
    .map(|i| {
      let t = i as f32 / sr;
      let env = (i as f32 / attack).min(1.0).min((len - i) as f32 / release);
      (tau * freq * t).sin() * env * 0.30
    })
    .collect()
}

/// A noise burst through a resonant band-pass filter, optionally with a low body
/// tone, with fast exponential decay: clicks, clacks and other mechanical hits.
fn synth_noise_hit(rng: &mut Rng, freq: f32, q: f32, len_ms: f32, body_hz: f32, body_gain: f32) -> Vec<f32> {
  let sr = SAMPLE_RATE as f32;
  let len = (sr * len_ms / 1000.0) as usize;
  // Biquad band-pass (RBJ cookbook, constant 0 dB peak gain).
  let w0 = 2.0 * std::f32::consts::PI * freq / sr;
  let alpha = w0.sin() / (2.0 * q);
  let a0 = 1.0 + alpha;
  let (b0, b2) = (alpha / a0, -alpha / a0);
  let (a1, a2) = (-2.0 * w0.cos() / a0, (1.0 - alpha) / a0);
  let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
  let decay = 1000.0 / (len_ms * 0.22);

  let mut out = Vec::with_capacity(len);
  for i in 0..len {
    let t = i as f32 / sr;
    let env = (-t * decay).exp();
    let attack = (i as f32 / 24.0).min(1.0);
    let noise = rng.unit() * 2.0 - 1.0;
    let y = b0 * noise + b2 * x2 - a1 * y1 - a2 * y2;
    x2 = x1;
    x1 = noise;
    y2 = y1;
    y1 = y;
    let body = (2.0 * std::f32::consts::PI * body_hz * t).sin() * body_gain * (-t * decay * 1.5).exp();
    out.push((y * 2.2 + body) * env.max(0.0) * attack);
  }
  out
}

/// Starts the audio thread. Returns `None` (after printing a warning) when no
/// output device is available, so the wrapper still works silently.
pub fn start(activity: Activity, volume: f32, sound: Sound) -> Option<thread::JoinHandle<()>> {
  let mut sink = match DeviceSinkBuilder::open_default_sink() {
    Ok(sink) => sink,
    Err(err) => {
      eprintln!("termtick: no audio output ({err}); running silently");
      return None;
    }
  };
  sink.log_on_drop(false);

  let handle = thread::Builder::new()
    .name("termtick-audio".into())
    .spawn(move || {
      let mut rng = Rng::seeded();
      let ticks = sound.variants(&mut rng);
      let mixer = sink.mixer();
      let mut last = usize::MAX;

      while !activity.stop.load(Ordering::Relaxed) {
        let pending = activity.chars.swap(0, Ordering::Relaxed);
        if pending > 0 {
          // Avoid repeating the same variant twice in a row.
          let mut idx = (rng.next_u64() as usize) % ticks.len();
          if idx == last {
            idx = (idx + 1) % ticks.len();
          }
          last = idx;
          // Busier bursts sound a little louder, with slight random variation.
          let density = (pending as f32 / 40.0).min(1.0);
          let gain = volume * (0.55 + 0.35 * density + 0.1 * rng.unit());
          let samples: Vec<f32> = ticks[idx].iter().map(|s| s * gain).collect();
          mixer.add(SamplesBuffer::new(nz!(1), nz!(48_000), samples));
          let jitter = rng.next_u64() % (JITTER_MS * 2 + 1);
          thread::sleep(Duration::from_millis(BASE_INTERVAL_MS - JITTER_MS + jitter));
        } else {
          thread::sleep(Duration::from_millis(8));
        }
      }
      drop(sink);
    })
    .ok()?;
  Some(handle)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn output_right_after_input_is_muted() {
    let a = Activity::new();
    a.add(5);
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 5);
    a.input();
    a.add(3);
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 0);
    thread::sleep(Duration::from_millis(INPUT_ECHO_MS + 20));
    a.add(4);
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 4);
  }
}
