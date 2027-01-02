//! Voice messages recorded here: the default microphone, through rodio as the sounds play (see
//! `voice.rs`), encoded to Ogg Opus as Telemost keeps them (RFC 7845), with the loudness levels of
//! the bars. The web client records in the page, which WebKitGTK cannot do without the GStreamer the
//! AppImage does not carry. One recording at a time, ten minutes at most, as in Telemost.
//!
//! The sound is the user's own, so it is encoded in the app's process, unlike a received voice
//! message, which is decoded apart (`voice::decode_apart`).

use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opus_rs::{Application, OpusEncoder};

/// The rate the sound is encoded at: Opus's own.
pub const RATE: u32 = 48_000;
/// 20 ms, the frame the web client's recorder gives too.
const FRAME: usize = (RATE / 50) as usize;
/// Speech is clear at this rate and ten minutes take about 2 MB.
const BITRATE: i32 = 32_000;
/// The longest recording: Telemost records ten minutes at most.
pub const MAX_MS: u64 = 10 * 60 * 1000;
/// The most loudness levels a voice message carries, as the web client keeps.
pub const LEVELS: usize = 200;
/// Live levels go to the interface this often, the loudest of the frames between.
const LEVEL_EVERY: usize = 3;
/// How long a stop waits for the recording thread.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// A WAV file that stands for the microphone, in debug builds only: for checks on a machine without one,
/// such as the test copy on a display of its own.
#[cfg(debug_assertions)]
const TEST_INPUT: &str = "MOSTIK_VOICE_INPUT";

/// A finished recording, ready to upload and to listen to.
#[derive(Debug)]
pub struct Recording {
    /// The Ogg Opus file.
    pub ogg: Vec<u8>,
    pub duration_ms: u64,
    /// Loudness levels 0 to 15, at most [`LEVELS`].
    pub levels: Vec<u8>,
}

/// The loudness level (0 to 15) of a frame, by its peak: -90 dB and below is 0, -10 dB and above 15,
/// as the web client's analyser reads it.
fn level(frame: &[f32]) -> u8 {
    let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
    if peak <= 0.0 {
        return 0;
    }
    let db = 20.0 * peak.log10();
    ((db + 90.0) / 80.0 * 16.0).floor().clamp(0.0, 15.0) as u8
}

/// At most `n` of `levels`, spread over them, as the web client thins out its analyser's.
fn thin(levels: &[u8], n: usize) -> Vec<u8> {
    if levels.len() <= n {
        return levels.to_vec();
    }
    (0..n).map(|i| levels[i * levels.len() / n]).collect()
}

/// Encodes 48 kHz mono sound into Ogg Opus as it comes.
struct Encoder {
    opus: OpusEncoder,
    ogg: PacketWriter<'static, Vec<u8>>,
    serial: u32,
    pre_skip: u64,
    /// Samples of the frame being filled.
    frame: Vec<f32>,
    /// Samples taken in all.
    samples: u64,
    /// One level for each frame.
    levels: Vec<u8>,
    packet: Vec<u8>,
}

impl Encoder {
    fn new(serial: u32) -> Result<Self, String> {
        let mut opus = OpusEncoder::new(RATE as i32, 1, Application::Voip).map_err(str::to_owned)?;
        opus.bitrate_bps = BITRATE;
        let pre_skip = opus.lookahead() as u64;
        let mut ogg = PacketWriter::new(Vec::new());
        let mut head = b"OpusHead".to_vec();
        head.push(1);
        head.push(1);
        head.extend_from_slice(&(pre_skip as u16).to_le_bytes());
        head.extend_from_slice(&RATE.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);
        ogg.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| e.to_string())?;
        let vendor = b"Mostik";
        let mut tags = b"OpusTags".to_vec();
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes());
        ogg.write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            opus,
            ogg,
            serial,
            pre_skip,
            frame: Vec::with_capacity(FRAME),
            samples: 0,
            levels: Vec::new(),
            packet: vec![0; 4000],
        })
    }

    fn duration_ms(&self) -> u64 {
        self.samples * 1000 / u64::from(RATE)
    }

    /// Takes a sample; returns the level of a frame it completes.
    fn push(&mut self, sample: f32) -> Result<Option<u8>, String> {
        self.frame.push(sample);
        self.samples += 1;
        if self.frame.len() < FRAME {
            return Ok(None);
        }
        let level = level(&self.frame);
        self.levels.push(level);
        self.encode(PacketWriteEndInfo::NormalPacket)?;
        Ok(Some(level))
    }

    /// Encodes the frame, filled up with silence, and ends the page where `end` says.
    fn encode(&mut self, end: PacketWriteEndInfo) -> Result<(), String> {
        self.frame.resize(FRAME, 0.0);
        let n = self
            .opus
            .encode(&self.frame, FRAME, &mut self.packet)
            .map_err(str::to_owned)?;
        self.frame.clear();
        // Where the sound ends after this packet, counting the pre-skip; the last one says where the
        // sound really ends, so the silence added to its frame is not played.
        let granule = self.pre_skip + self.samples;
        self.ogg
            .write_packet(self.packet[..n].to_vec(), self.serial, end, granule)
            .map_err(|e| e.to_string())
    }

    fn finish(mut self) -> Result<Recording, String> {
        // The last packet ends the stream, even with nothing left of a frame.
        self.encode(PacketWriteEndInfo::EndStream)?;
        let duration_ms = self.duration_ms();
        let levels = thin(&self.levels, LEVELS);
        Ok(Recording {
            ogg: self.ogg.into_inner(),
            duration_ms,
            levels,
        })
    }
}

/// The recording going on.
struct Active {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Recording, String>>,
    _thread: JoinHandle<()>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// The sound to record: the default microphone, or the file [`TEST_INPUT`] names, at [`RATE`] mono.
fn open_input() -> Result<(Box<dyn Iterator<Item = f32> + Send>, bool), String> {
    let mono = NonZero::<u16>::MIN;
    let rate = NonZero::new(RATE).unwrap_or(NonZero::<u32>::MIN);
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(TEST_INPUT) {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let decoder = rodio::Decoder::try_from(file).map_err(|e| e.to_string())?;
        return Ok((
            Box::new(rodio::source::UniformSourceIterator::new(decoder, mono, rate)),
            true,
        ));
    }
    let mic = rodio::microphone::MicrophoneBuilder::new()
        .default_device()
        .map_err(|e| e.to_string())?
        .default_config()
        .map_err(|e| e.to_string())?
        .prefer_channel_counts([mono])
        .prefer_sample_rates([rate])
        .open_stream()
        .map_err(|e| e.to_string())?;
    Ok((
        Box::new(rodio::source::UniformSourceIterator::new(mic, mono, rate)),
        false,
    ))
}

/// Starts recording from the microphone on a thread of its own. `level` hears the loudness (0 to 15)
/// and the length so far, several times a second; `limit` runs when the recording reaches
/// [`MAX_MS`] or its sound ends, and then waits for [`stop`] to be taken.
pub fn start(level: impl Fn(u8, u64) + Send + 'static, limit: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let mut active = ACTIVE.lock().map_err(|e| e.to_string())?;
    if active.is_some() {
        return Err("already recording".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (opened_tx, opened_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("voice-recorder".into())
        .spawn(move || {
            // The microphone stream is not Send on every system: it is made and read here.
            let (input, from_file) = match open_input() {
                Ok(input) => input,
                Err(e) => {
                    let _ = opened_tx.send(Err(e));
                    return;
                }
            };
            let mut encoder = match Encoder::new(rand_serial()) {
                Ok(encoder) => encoder,
                Err(e) => {
                    let _ = opened_tx.send(Err(e));
                    return;
                }
            };
            // Nobody waits any more: the microphone took too long to open, and the recording was given up.
            if opened_tx.send(Ok(())).is_err() {
                return;
            }
            let started = Instant::now();
            let mut loudest = 0u8;
            let mut frames = 0usize;
            for sample in input {
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                let frame_level = match encoder.push(sample) {
                    Ok(level) => level,
                    Err(e) => {
                        let _ = result_tx.send(Err(e));
                        return;
                    }
                };
                let Some(frame_level) = frame_level else { continue };
                frames += 1;
                loudest = loudest.max(frame_level);
                if frames.is_multiple_of(LEVEL_EVERY) {
                    level(loudest, encoder.duration_ms());
                    loudest = 0;
                }
                if encoder.duration_ms() >= MAX_MS {
                    break;
                }
                // A file comes as fast as it reads: held to the pace of a microphone.
                if from_file {
                    let ahead = Duration::from_millis(encoder.duration_ms()).saturating_sub(started.elapsed());
                    std::thread::sleep(ahead);
                }
            }
            let stopped = flag.load(Ordering::SeqCst);
            let result = encoder.finish();
            if !stopped {
                // The limit, or the end of the sound: the interface takes the recording with a stop.
                limit();
            }
            let _ = result_tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    match opened_rx.recv_timeout(STOP_WAIT) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            // The thread stops as soon as the microphone opens, if it ever does.
            stop.store(true, Ordering::SeqCst);
            return Err("the microphone did not open".into());
        }
    }
    *active = Some(Active {
        stop,
        result: result_rx,
        _thread: thread,
    });
    Ok(())
}

/// Stops the recording and gives it, if one was going on.
pub fn stop() -> Option<Result<Recording, String>> {
    let active = ACTIVE.lock().ok()?.take()?;
    active.stop.store(true, Ordering::SeqCst);
    Some(
        active
            .result
            .recv_timeout(STOP_WAIT)
            .unwrap_or_else(|_| Err("the recording did not stop".into())),
    )
}

/// Stops the recording and throws it away.
pub fn cancel() {
    let _ = stop();
}

/// A serial number for the Ogg stream: any will do, one file holds one stream.
fn rand_serial() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    nanos ^ std::process::id().rotate_left(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of a tone at `amplitude`, 48 kHz.
    fn tone(seconds: f32, amplitude: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        (0..n)
            .map(|i| amplitude * (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin())
            .collect()
    }

    fn record(samples: &[f32]) -> Recording {
        let mut encoder = Encoder::new(7).unwrap();
        for &s in samples {
            encoder.push(s).unwrap();
        }
        encoder.finish().unwrap()
    }

    /// What is recorded decodes to the same sound, as long as it was: the file Telemost gets is a
    /// proper Ogg Opus one.
    #[test]
    fn a_recording_decodes_to_its_sound() {
        let rec = record(&tone(1.5, 0.3));
        assert_eq!(rec.duration_ms, 1500);
        assert!(rec.ogg.starts_with(b"OggS"));
        let audio = crate::voice::decode_for_test(&rec.ogg).unwrap();
        let ms = audio.len() as u64 * 1000 / u64::from(crate::voice::RATE);
        assert!((1480..=1520).contains(&ms), "{ms}");
        // A tone, not silence.
        let mid = &audio[6_000..24_000];
        let rms = (mid.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / mid.len() as f64).sqrt() / 32767.0;
        assert!(rms > 0.1, "{rms}");
        // Speech-sized: about 32 kbit/s.
        assert!(rec.ogg.len() < 10_000, "{}", rec.ogg.len());
    }

    /// Loud and quiet parts make high and low bars, at most [`LEVELS`] of them.
    #[test]
    fn levels_follow_the_loudness() {
        let mut sound = tone(1.0, 0.8);
        sound.extend(std::iter::repeat_n(0.0, RATE as usize));
        let rec = record(&sound);
        assert_eq!(rec.levels.len(), 100);
        assert!(rec.levels[..50].iter().all(|&l| l >= 14), "{:?}", &rec.levels[..50]);
        assert!(rec.levels[51..].iter().all(|&l| l == 0), "{:?}", &rec.levels[51..]);
        let long = record(&vec![0.5; RATE as usize * 10]);
        assert_eq!(long.levels.len(), LEVELS);
    }

    #[test]
    fn levels_of_a_frame() {
        assert_eq!(level(&[0.0; 4]), 0);
        assert_eq!(level(&[1.0]), 15);
        assert_eq!(level(&[-0.1]), 14);
        // -60 dB.
        assert_eq!(level(&[0.001]), 6);
        assert_eq!(thin(&[1, 2, 3, 4], 2), [1, 3]);
        assert_eq!(thin(&[1, 2], 5), [1, 2]);
    }

    /// An empty recording still makes a whole file.
    #[test]
    fn an_empty_recording_is_a_file() {
        let rec = record(&[]);
        assert_eq!(rec.duration_ms, 0);
        assert!(rec.levels.is_empty());
        assert!(crate::voice::decode_for_test(&rec.ogg).is_ok());
    }
}
