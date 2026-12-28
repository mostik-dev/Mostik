//! Notification sounds and the ringtone: WAV files rendered by `scripts/sounds.py`, built into the binary and
//! played through the system's default output (PipeWire or PulseAudio via ALSA on Linux,
//! WASAPI on Windows).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The sound files, by the ids of [`mostik_core::NOTIFICATION_SOUNDS`]; `none` and `system` have none.
const FILES: &[(&str, &[u8])] = &[
    ("marimba", include_bytes!("../sounds/marimba.wav")),
    ("chime", include_bytes!("../sounds/chime.wav")),
    ("drop", include_bytes!("../sounds/drop.wav")),
    ("knock", include_bytes!("../sounds/knock.wav")),
    ("glass", include_bytes!("../sounds/glass.wav")),
    ("electric_piano", include_bytes!("../sounds/electric_piano.wav")),
    ("retro", include_bytes!("../sounds/retro.wav")),
];

/// The ring of an incoming call: one pass of a loop, rendered to join seamlessly end to start.
const RINGTONE: &[u8] = include_bytes!("../sounds/ringtone.wav");

/// How long the ringtone waits before it tries again an output it could not open.
const RING_RETRY: Duration = Duration::from_secs(2);

/// Rings the ringtone round and round for as long as `keep` says so (asked every 50 ms, so the
/// ringing stops at once). Blocks until then even without a sound: an output that cannot be
/// opened (none, or one taken by another program) is tried again every few seconds, and the
/// call rings on meanwhile. Run it on a thread of its own.
pub fn ring_while(keep: impl Fn() -> bool) {
    let mut failed = false;
    while keep() {
        let Err(e) = ring_loop(&keep) else { return };
        if !failed {
            eprintln!("ringtone: {e}");
            failed = true;
        }
        let retry = std::time::Instant::now() + RING_RETRY;
        while keep() && std::time::Instant::now() < retry {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn ring_loop(keep: &dyn Fn() -> bool) -> Result<(), Box<dyn std::error::Error>> {
    use rodio::Source;

    let mut sink = rodio::DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    player.append(rodio::Decoder::new(std::io::Cursor::new(RINGTONE))?.repeat_infinite());
    while keep() {
        std::thread::sleep(Duration::from_millis(50));
    }
    player.stop();
    Ok(())
}

/// A burst of messages gives one sound, not a pile of them.
const MIN_GAP: Duration = Duration::from_millis(700);

static LAST_PLAYED_MS: AtomicU64 = AtomicU64::new(0);

/// Whether a sound may start now, whoever plays it; the next one has to wait for its turn then.
pub fn due() -> bool {
    let now = mostik_yandex::clock::now_ms();
    let last = LAST_PLAYED_MS.swap(now, Ordering::SeqCst);
    now.saturating_sub(last) >= MIN_GAP.as_millis() as u64
}

/// Sound `id` as its name and file; an unknown id, `none` and `system` have none.
fn file(id: &str) -> Option<(&'static str, &'static [u8])> {
    FILES.iter().find(|(name, _)| *name == id).copied()
}

/// The name of the file of sound `id` in the app's bundle on macOS (`tauri.conf.json`). None if Mostik does not run
/// from its bundle, as in development.
pub fn bundled(id: &str) -> Option<String> {
    let name = bundle_name(file(id)?.0);
    let resources = std::env::current_exe().ok()?.parent()?.with_file_name("Resources");
    resources.join(&name).is_file().then_some(name)
}

/// With the extension: `Glass` is a sound of macOS too.
fn bundle_name(id: &str) -> String {
    format!("{id}.wav")
}

/// Lets the next sound start whatever has just been heard: the user asks for it.
pub fn let_next() {
    LAST_PLAYED_MS.store(0, Ordering::SeqCst);
}

/// Plays sound `id` of a notification on a thread of its own: silence while the system keeps notifications back.
/// Whose turn it is comes after that question: answers that come late come together.
pub fn play(id: &str) {
    let Some((name, wav)) = file(id) else { return };
    std::thread::spawn(move || {
        if !crate::dnd::on()
            && due()
            && let Err(e) = play_blocking(wav)
        {
            eprintln!("sound {name}: {e}");
        }
    });
}

/// Opens the default output for the length of one sound: an output kept open would show the
/// app as playing all the time.
fn play_blocking(wav: &'static [u8]) -> Result<(), Box<dyn std::error::Error>> {
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let player = rodio::play(sink.mixer(), std::io::Cursor::new(wav))?;
    player.sleep_until_end();
    // The device buffer still holds the end of the sound.
    std::thread::sleep(Duration::from_millis(150));
    Ok(())
}

#[cfg(test)]
mod tests {
    use mostik_core::{NOTIFICATION_SOUNDS, SYSTEM_SOUND};

    use super::*;

    #[test]
    fn every_offered_sound_has_a_file() {
        let own = || {
            NOTIFICATION_SOUNDS
                .iter()
                .filter(|id| !["none", SYSTEM_SOUND].contains(id))
        };
        for id in own() {
            let wav = FILES.iter().find(|(name, _)| name == id).map(|(_, wav)| wav);
            assert!(wav.is_some_and(|w| w.starts_with(b"RIFF")), "no WAV for sound {id}");
        }
        assert_eq!(FILES.len(), own().count());
        assert!(RINGTONE.starts_with(b"RIFF"));
    }

    #[test]
    fn a_burst_gives_one_sound_and_a_choice_another() {
        assert!(due());
        assert!(!due());
        let_next();
        assert!(due());
    }

    /// macOS looks for a notification's sound at the top of the bundle's `Resources`, and plays one of its own
    /// for a name it does not find.
    #[test]
    fn the_macos_bundle_has_every_sound() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("the config");
        let bundled: std::collections::BTreeMap<String, String> =
            serde_json::from_value(conf["bundle"]["macOS"]["files"].clone()).expect("the files");
        let expected = FILES.iter().map(|(id, _)| {
            let name = bundle_name(id);
            (format!("Resources/{name}"), format!("sounds/{name}"))
        });
        assert_eq!(bundled, expected.collect());
    }
}
