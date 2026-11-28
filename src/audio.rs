//! Long-running audio engine: synthesizes all sounds into memory once, then
//! plays them from a dedicated thread while the wrapped program produces output.
//! Every sound is generated here; there are no audio files.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, SampleRate, nz};

use crate::printable::Counts;

const RATE: SampleRate = nz!(48_000);
const SAMPLE_RATE: u32 = RATE.get();
const VARIANTS: usize = 8;
/// Seed for synthesizing the sounds, so every character sounds the same in every run.
const SYNTH_SEED: u64 = 0x7e57_71c4_5eed_0001;
/// Gap between two ticks while text keeps coming: at most 20 ticks/s, evenly spaced.
const BASE_INTERVAL_MS: u64 = 50;

/// Output that moves the cursor this soon after a keystroke is treated as a TUI
/// redrawing its input box (an echo too elaborate to match character by
/// character) and stays silent. Plain echoes are skipped exactly instead; see
/// `echo.rs`.
const INPUT_ECHO_MS: u64 = 150;
/// Shortest gap between two newline (or carriage return) sounds, so a multi-line
/// redraw plays once.
const NEWLINE_INTERVAL_MS: u64 = 120;
/// Cursor moves closer together than this belong to one burst (a redraw or a
/// spinner), which plays the cursor sound only once, at its start.
const CURSOR_QUIET_MS: u64 = 250;
/// Pitch of the cursor beep's carrier.
const CURSOR_HZ: f32 = 5340.0;
/// The step between the cursor beep, the `beep` carriage return and the `beep` line
/// feed, and between the `trill` carriage return and line feed: the gap between the
/// two closest blip pitches.
const LINE_GAP_HZ: f32 = 180.0;
/// Carriage return pitch of the `beep` newline sound, one step below the cursor beep.
const BEEP_RETURN_HZ: f32 = CURSOR_HZ - LINE_GAP_HZ;
/// Carriage return pitch of the `trill` newline sound.
const TRILL_RETURN_HZ: f32 = 1800.0;

/// Shared state between the input and output threads and the audio thread.
#[derive(Clone)]
pub struct Activity {
  chars: Arc<AtomicUsize>,
  /// Code point of the last character of new text; it picks the tick sound.
  last_char: Arc<AtomicU32>,
  newlines: Arc<AtomicUsize>,
  returns: Arc<AtomicUsize>,
  cursor: Arc<AtomicUsize>,
  stop: Arc<AtomicBool>,
  started: Instant,
  /// Milliseconds since `started` of the last keystroke, plus one; 0 means none yet.
  last_input: Arc<AtomicU64>,
  /// The audio thread, woken when there is something to play.
  waker: Arc<OnceLock<thread::Thread>>,
}

impl Activity {
  pub fn new() -> Self {
    Activity {
      chars: Arc::new(AtomicUsize::new(0)),
      last_char: Arc::new(AtomicU32::new(0)),
      newlines: Arc::new(AtomicUsize::new(0)),
      returns: Arc::new(AtomicUsize::new(0)),
      cursor: Arc::new(AtomicUsize::new(0)),
      stop: Arc::new(AtomicBool::new(false)),
      started: Instant::now(),
      last_input: Arc::new(AtomicU64::new(0)),
      waker: Arc::new(OnceLock::new()),
    }
  }

  fn wake(&self) {
    if let Some(t) = self.waker.get() {
      t.unpark();
    }
  }

  fn now_ms(&self) -> u64 {
    self.started.elapsed().as_millis() as u64
  }

  /// Records that the user just typed something.
  pub fn input(&self) {
    self.last_input.store(self.now_ms() + 1, Ordering::Relaxed);
  }

  /// Records what a chunk of output printed (with plain echoes already removed),
  /// unless it is a redraw right after a keystroke.
  pub fn add(&self, c: Counts) {
    if c == Counts::default() {
      return;
    }
    let last = self.last_input.load(Ordering::Relaxed);
    if c.cursor > 0 && last != 0 && (self.now_ms() + 1).saturating_sub(last) < INPUT_ECHO_MS {
      return;
    }
    if let Some(code) = c.last_char {
      self.last_char.store(code, Ordering::Relaxed);
    }
    self.chars.fetch_add(c.chars, Ordering::Relaxed);
    self.newlines.fetch_add(c.newlines, Ordering::Relaxed);
    self.returns.fetch_add(c.returns, Ordering::Relaxed);
    self.cursor.fetch_add(c.cursor, Ordering::Relaxed);
    self.wake();
  }

  pub fn stop(&self) {
    self.stop.store(true, Ordering::Relaxed);
    self.wake();
  }
}

/// Tiny xorshift PRNG for synthesizing noise and varied sound lengths, always
/// from `SYNTH_SEED`; no extra dependency.
struct Rng(u64);

impl Rng {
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
  /// Short pure-tone beeps, a pitch and length per character, like a film computer
  /// printing a readout.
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

  /// The tick sounds; character code `c` plays variant `c % len`.
  fn variants(self, rng: &mut Rng) -> Vec<Vec<f32>> {
    match self {
      // Pure tones in the 4-6 kHz "data chatter" range of classic sci-fi consoles, at
      // unrelated pitches with mixed lengths, so a stream reads as busy computation.
      // Six short beeps, then the same six pitches long, so neighboring codes (a, b,
      // c...) step up in pitch.
      Sound::Blip => {
        let pitches = [4270.0, 4450.0, 4640.0, 4970.0, 5340.0, 5670.0];
        let short: Vec<_> = pitches
          .iter()
          .map(|&f| synth_blip(f, 14.0 + rng.unit() * 8.0))
          .collect();
        let long: Vec<_> = pitches
          .iter()
          .map(|&f| synth_blip(f, 28.0 + rng.unit() * 14.0))
          .collect();
        short.into_iter().chain(long).collect()
      }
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

/// Waveform of the `trill` and `low` newline sounds. All but sine are band-limited (built from
/// harmonics below Nyquist), so they stay clean instead of aliasing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wave {
  /// Pure and round.
  Sine,
  /// Hollow, buzzy, like an old computer speaker.
  Square,
  /// Between sine and square: soft but a little reedy.
  Triangle,
  /// Bright and brassy.
  Saw,
  /// Narrow 25% pulse: nasal, classic 8-bit.
  Pulse,
  /// Bright and buzzy: equal-ish harmonics 1 to 4 (the 3rd strongest) and nothing
  /// above, the spectrum of a classic sci-fi console tone.
  Console,
}

impl Wave {
  pub const NAMES: &'static str = "console, sine, square, triangle, saw, pulse";

  pub fn parse(name: &str) -> Option<Wave> {
    match name {
      "sine" => Some(Wave::Sine),
      "square" => Some(Wave::Square),
      "triangle" => Some(Wave::Triangle),
      "saw" => Some(Wave::Saw),
      "pulse" => Some(Wave::Pulse),
      "console" => Some(Wave::Console),
      _ => None,
    }
  }

  /// Amplitude of harmonic `n` (1 = fundamental) as a sine component.
  fn harmonic(self, n: usize) -> f32 {
    let nf = n as f32;
    match self {
      Wave::Sine => {
        if n == 1 {
          1.0
        } else {
          0.0
        }
      }
      Wave::Square => {
        if n % 2 == 1 {
          1.0 / nf
        } else {
          0.0
        }
      }
      Wave::Triangle => {
        if n % 2 == 1 {
          let sign = if (n / 2).is_multiple_of(2) { 1.0 } else { -1.0 };
          sign / (nf * nf)
        } else {
          0.0
        }
      }
      Wave::Saw => 1.0 / nf,
      // Fourier series of a pulse with duty 0.25 (sine part after a phase shift).
      Wave::Pulse => (std::f32::consts::PI * nf * 0.25).sin() / nf,
      // Relative levels of 0, +1.3, +5.6 and +2.5 dB.
      Wave::Console => [1.0, 1.16, 1.9, 1.33].get(n - 1).copied().unwrap_or(0.0),
    }
  }
}

/// A gated beep of any waveform with linear rise and fall, normalized to a loudness
/// close to the sine blip (harmonic-rich shapes are scaled a little quieter since
/// they sound louder).
fn synth_wave(freq: f32, len_ms: f32, wave: Wave, attack_ms: f32, release_ms: f32) -> Vec<f32> {
  let sr = SAMPLE_RATE as f32;
  let len = (sr * len_ms / 1000.0) as usize;
  let attack = sr * attack_ms / 1000.0;
  let release = sr * release_ms / 1000.0;
  let tau = 2.0 * std::f32::consts::PI;
  let harmonics: Vec<(f32, f32)> = (1..)
    .map(|n| (n as f32 * freq, wave.harmonic(n)))
    .take_while(|&(f, _)| f < sr * 0.45)
    .filter(|&(_, a)| a != 0.0)
    .collect();
  let mut out: Vec<f32> = (0..len)
    .map(|i| {
      let t = i as f32 / sr;
      let env = (i as f32 / attack).min(1.0).min((len - i) as f32 / release);
      harmonics.iter().map(|&(f, a)| (tau * f * t).sin() * a).sum::<f32>() * env
    })
    .collect();
  let rms = (out.iter().map(|s| s * s).sum::<f32>() / len as f32).sqrt();
  let target = if wave == Wave::Sine { 0.21 } else { 0.15 };
  if rms > 0.0 {
    out.iter_mut().for_each(|s| *s *= target / rms);
  }
  out
}

/// The sound played once when the program starts moving the cursor (a redraw).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
  /// A metallic 5.3 kHz beep, a console "processing" pulse.
  Pulse,
  /// No cursor sound.
  None,
}

impl Cursor {
  pub const NAMES: &'static str = "pulse, none";

  pub fn parse(name: &str) -> Option<Cursor> {
    match name {
      "pulse" => Some(Cursor::Pulse),
      "none" => Some(Cursor::None),
      _ => None,
    }
  }

  fn samples(self) -> Option<Vec<f32>> {
    match self {
      Cursor::Pulse => Some(synth_pulse_beep(CURSOR_HZ)),
      Cursor::None => None,
    }
  }
}

/// Lets one event through per burst: it fires on the first hit after at least
/// `quiet` without hits.
struct Burst {
  quiet: Duration,
  last_hit: Option<Instant>,
}

impl Burst {
  fn new(quiet_ms: u64) -> Self {
    Burst {
      quiet: Duration::from_millis(quiet_ms),
      last_hit: None,
    }
  }

  fn hit(&mut self, now: Instant) -> bool {
    let fire = self.last_hit.is_none_or(|t| now.duration_since(t) >= self.quiet);
    self.last_hit = Some(now);
    fire
  }
}

/// A 78 ms beep: a carrier with side tones 2.02 kHz below (-14 dB) and above
/// (-8 dB), which gives it a slightly metallic ring. Fast 2.5 ms edges, and the pitch
/// sags about 1.5% over the second half, like a tone generator under load.
fn synth_pulse_beep(carrier: f32) -> Vec<f32> {
  let sr = SAMPLE_RATE as f32;
  let len = (sr * 0.078) as usize;
  let (attack, release) = (sr * 0.0025, sr * 0.0035);
  let partials = [(carrier, 1.0f32), (carrier - 2020.0, 0.2), (carrier + 2020.0, 0.4)];
  let tau = 2.0 * std::f32::consts::PI;
  let mut phases = [0.0f32; 3];
  let mut out: Vec<f32> = (0..len)
    .map(|i| {
      let progress = i as f32 / len as f32;
      let sag = 1.0 - 0.015 * ((progress - 0.5).max(0.0) * 2.0);
      let env = (i as f32 / attack).min(1.0).min((len - i) as f32 / release);
      let mut v = 0.0;
      for (phase, &(freq, amp)) in phases.iter_mut().zip(partials.iter()) {
        *phase += tau * freq * sag / sr;
        v += phase.sin() * amp;
      }
      v * env
    })
    .collect();
  let rms = (out.iter().map(|s| s * s).sum::<f32>() / len as f32).sqrt();
  out.iter_mut().for_each(|s| *s *= 0.16 / rms);
  out
}

/// Tone pulses of `on_ms` separated by `off_ms` of silence: a "brrr" trill.
fn synth_trill(freq: f32, wave: Wave, pulses: usize, on_ms: f32, off_ms: f32) -> Vec<f32> {
  let pulse = synth_wave(freq, on_ms, wave, 3.0, 3.0);
  let gap = (SAMPLE_RATE as f32 * off_ms / 1000.0) as usize;
  let mut out = Vec::new();
  for i in 0..pulses {
    if i > 0 {
      out.extend(std::iter::repeat_n(0.0, gap));
    }
    out.extend_from_slice(&pulse);
  }
  out
}

/// Which of the two newline sounds: a line feed, or a carriage return without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
  Feed,
  Return,
}

impl Line {
  /// The character code of the control character.
  fn code(self) -> u32 {
    match self {
      Line::Feed => u32::from(b'\n'),
      Line::Return => u32::from(b'\r'),
    }
  }
}

/// The tick sound for character code `code`: variant `code % len`.
fn tick(ticks: &[Vec<f32>], code: u32) -> &[f32] {
  &ticks[code as usize % ticks.len()]
}

/// The line feed pitch is one step below the carriage return pitch.
fn line_hz(return_hz: f32, line: Line) -> f32 {
  match line {
    Line::Feed => return_hz - LINE_GAP_HZ,
    Line::Return => return_hz,
  }
}

/// The sound played when a new line starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Newline {
  /// The text sound picked by the control character's code, like any other
  /// character: code 10 for a line feed, 13 for a carriage return.
  Char,
  /// The cursor beep in steps of 180 Hz lower: 5.16 kHz for a carriage return and
  /// 4.98 kHz for a line feed, under the cursor's 5.34 kHz.
  Beep,
  /// Two quick pulses (22 ms on, 20 ms off) in a buzzy waveform, a short burst of
  /// the trilling tone of a classic sci-fi console: 1.8 kHz for a carriage return,
  /// 1.62 kHz for a line feed.
  Trill,
  /// One longer, low beep at 440 Hz, like a console acknowledging a line; its
  /// waveform is chosen separately.
  Low,
  /// A quick rising pitch sweep (3 to 6 kHz).
  Chirp,
  /// Two short beeps, high then lower.
  Double,
  /// A soft mechanical thud, like a carriage return.
  Thunk,
  /// No newline sound; line feeds are silent.
  None,
}

impl Newline {
  pub const NAMES: &'static str = "char, beep, trill, low, chirp, double, thunk, none";

  pub fn parse(name: &str) -> Option<Newline> {
    match name {
      "char" => Some(Newline::Char),
      "beep" => Some(Newline::Beep),
      "trill" => Some(Newline::Trill),
      "low" => Some(Newline::Low),
      "chirp" => Some(Newline::Chirp),
      "double" => Some(Newline::Double),
      "thunk" => Some(Newline::Thunk),
      "none" => Some(Newline::None),
      _ => None,
    }
  }

  /// The sound for `line`. `char` plays the text sound in `ticks` for its code;
  /// `beep` and `trill` play their line feed 180 Hz below their carriage return; the
  /// other sounds play their carriage return an octave up.
  fn samples(self, rng: &mut Rng, wave: Wave, ticks: &[Vec<f32>], line: Line) -> Option<Vec<f32>> {
    let pitch = match line {
      Line::Feed => 1.0,
      Line::Return => 2.0,
    };
    match self {
      Newline::Char => Some(tick(ticks, line.code()).to_vec()),
      Newline::Beep => Some(synth_pulse_beep(line_hz(BEEP_RETURN_HZ, line))),
      Newline::Trill => Some(synth_trill(line_hz(TRILL_RETURN_HZ, line), wave, 2, 22.0, 20.0)),
      // Soft trapezoid envelope (~18 ms rise, ~15 ms fall): a tone, not a click.
      Newline::Low => Some(synth_wave(440.0 * pitch, 78.0, wave, 18.0, 15.0)),
      Newline::Chirp => Some(synth_sweep(3000.0 * pitch, 6000.0 * pitch, 38.0)),
      Newline::Double => {
        let mut out = synth_blip(5340.0 * pitch, 16.0);
        out.extend(std::iter::repeat_n(0.0, (SAMPLE_RATE as usize) * 22 / 1000));
        out.extend(synth_blip(4270.0 * pitch, 24.0));
        Some(out)
      }
      Newline::Thunk => Some(synth_noise_hit(rng, 650.0 * pitch, 2.0, 40.0, 140.0 * pitch, 0.9)),
      Newline::None => None,
    }
  }
}

/// A gated sine whose pitch glides exponentially from `from` to `to`.
fn synth_sweep(from: f32, to: f32, len_ms: f32) -> Vec<f32> {
  let sr = SAMPLE_RATE as f32;
  let len = (sr * len_ms / 1000.0) as usize;
  let attack = sr * 0.001;
  let release = sr * 0.006;
  let mut phase = 0.0f32;
  (0..len)
    .map(|i| {
      let freq = from * (to / from).powf(i as f32 / len as f32);
      phase += 2.0 * std::f32::consts::PI * freq / sr;
      let env = (i as f32 / attack).min(1.0).min((len - i) as f32 / release);
      phase.sin() * env * 0.30
    })
    .collect()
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

/// Opens the default output device and starts the audio thread. Fails when no
/// output device is available.
pub fn start(
  activity: Activity,
  volume: f32,
  sound: Sound,
  newline: Newline,
  wave: Wave,
  cursor: Cursor,
) -> Result<thread::JoinHandle<()>> {
  // rodio's default error callback prints to stderr, which would land in the
  // middle of the wrapped program's screen (ALSA reports every buffer underrun).
  let mut sink = DeviceSinkBuilder::from_default_device()
    .and_then(|builder| builder.with_error_callback(|_| {}).open_sink_or_fallback())
    .context("no audio output device")?;
  sink.log_on_drop(false);

  let handle = thread::Builder::new()
    .name("termtick-audio".into())
    .spawn(move || {
      let _ = activity.waker.set(thread::current());
      let mut synth_rng = Rng(SYNTH_SEED);
      let ticks = sound.variants(&mut synth_rng);
      let newline_sound = newline.samples(&mut synth_rng, wave, &ticks, Line::Feed);
      let return_sound = newline.samples(&mut synth_rng, wave, &ticks, Line::Return);
      let cursor_sound = cursor.samples();
      let mixer = sink.mixer();
      let play = |samples: &[f32], gain: f32| {
        let samples: Vec<f32> = samples.iter().map(|s| s * gain).collect();
        mixer.add(SamplesBuffer::new(nz!(1), RATE, samples));
      };
      let mut last_newline: Option<Instant> = None;
      let mut cursor_burst = Burst::new(CURSOR_QUIET_MS);

      while !activity.stop.load(Ordering::Relaxed) {
        let pending = activity.chars.swap(0, Ordering::Relaxed);
        let lines = activity.newlines.swap(0, Ordering::Relaxed);
        let returns = activity.returns.swap(0, Ordering::Relaxed);
        // The cursor sound plays once per burst of cursor moves, mixed under the blips.
        if activity.cursor.swap(0, Ordering::Relaxed) > 0
          && cursor_burst.hit(Instant::now())
          && let Some(beep) = &cursor_sound
        {
          play(beep, volume * 0.8);
        }
        let newline_due = last_newline.is_none_or(|t| t.elapsed() >= Duration::from_millis(NEWLINE_INTERVAL_MS));
        // A line feed wins over a bare carriage return; either takes this slot
        // instead of a character tick.
        let line_sound = match (lines > 0, returns > 0) {
          (true, _) => newline_sound.as_ref(),
          (false, true) => return_sound.as_ref(),
          _ => None,
        };
        // Text ticks are a little louder in busier bursts.
        let tick_gain = volume * (0.6 + 0.35 * (pending as f32 / 40.0).min(1.0));
        if let (Some(sound), true) = (line_sound, newline_due) {
          // As loud as a text tick when it is one.
          play(
            sound,
            if newline == Newline::Char {
              tick_gain
            } else {
              volume * 0.9
            },
          );
          last_newline = Some(Instant::now());
          thread::sleep(Duration::from_millis(BASE_INTERVAL_MS));
        } else if pending > 0 {
          // The last character printed picks the sound, so the same character always
          // sounds the same. Faster text than the tick rate plays its latest character.
          play(tick(&ticks, activity.last_char.load(Ordering::Relaxed)), tick_gain);
          thread::sleep(Duration::from_millis(BASE_INTERVAL_MS));
        } else {
          // Nothing to play: sleep until `Activity` wakes us. The timeout is only
          // a safety net.
          thread::park_timeout(Duration::from_millis(500));
        }
      }
      drop(sink);
    })
    .context("failed to start the audio thread")?;
  Ok(handle)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn counts(chars: usize, newlines: usize, returns: usize, cursor: usize) -> Counts {
    Counts {
      chars,
      newlines,
      returns,
      cursor,
      last_char: None,
    }
  }

  #[test]
  fn only_redraws_right_after_input_are_muted() {
    let a = Activity::new();
    a.add(counts(5, 1, 1, 2));
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 5);
    assert_eq!(a.newlines.swap(0, Ordering::Relaxed), 1);
    assert_eq!(a.returns.swap(0, Ordering::Relaxed), 1);
    assert_eq!(a.cursor.swap(0, Ordering::Relaxed), 2);
    a.input();
    // A redraw (it moves the cursor) right after a keystroke is muted...
    a.add(counts(3, 1, 1, 2));
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 0);
    assert_eq!(a.cursor.swap(0, Ordering::Relaxed), 0);
    // ...but other output still sounds, even while the user types.
    a.add(counts(6, 1, 0, 0));
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 6);
    assert_eq!(a.newlines.swap(0, Ordering::Relaxed), 1);
    thread::sleep(Duration::from_millis(INPUT_ECHO_MS + 20));
    a.add(counts(4, 0, 0, 1));
    assert_eq!(a.chars.swap(0, Ordering::Relaxed), 4);
  }

  #[test]
  fn the_last_character_of_sounding_output_picks_the_tick() {
    let a = Activity::new();
    let text = |code: char| Counts {
      last_char: Some(code.into()),
      ..counts(1, 0, 0, 0)
    };
    a.add(text('x'));
    assert_eq!(a.last_char.load(Ordering::Relaxed), u32::from('x'));
    // A muted redraw leaves it alone.
    a.input();
    a.add(Counts { cursor: 1, ..text('y') });
    assert_eq!(a.last_char.load(Ordering::Relaxed), u32::from('x'));
  }

  #[test]
  fn char_newline_plays_the_ticks_of_codes_10_and_13() {
    let ticks = Sound::Blip.variants(&mut Rng(SYNTH_SEED));
    let line = |l| Newline::Char.samples(&mut Rng(SYNTH_SEED), Wave::Console, &ticks, l);
    assert_eq!(line(Line::Feed), Some(ticks[10].clone()));
    assert_eq!(line(Line::Return), Some(ticks[1].clone()));
  }

  #[test]
  fn line_beeps_step_down_180_hz_from_the_cursor_beep() {
    assert_eq!(line_hz(BEEP_RETURN_HZ, Line::Return), CURSOR_HZ - 180.0);
    assert_eq!(line_hz(BEEP_RETURN_HZ, Line::Feed), CURSOR_HZ - 360.0);
    assert_eq!(line_hz(TRILL_RETURN_HZ, Line::Feed), 1620.0);
  }

  #[test]
  fn cursor_burst_fires_once_until_quiet() {
    let mut b = Burst::new(250);
    let t = Instant::now();
    let ms = Duration::from_millis;
    assert!(b.hit(t));
    // A redraw every 100 ms keeps the burst going: no repeats.
    assert!(!b.hit(t + ms(100)));
    assert!(!b.hit(t + ms(200)));
    assert!(!b.hit(t + ms(300)));
    // After 250 ms of quiet, the next move starts a new burst.
    assert!(b.hit(t + ms(600)));
  }
}
