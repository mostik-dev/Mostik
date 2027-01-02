//! Voice messages: downloaded, decoded apart and played here (see `crate::voice`), one at a time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mostik_ipc::cmd::{self, Args, Out, VoiceArgs};
use mostik_ipc::{RecordedVoice, RecordingLevel, VoiceEnded};
use tauri::{AppHandle, Emitter};

use super::{AppState, live, web_error};
use crate::recorder::{self, Recording};
use crate::voice::{self, Audio};

/// The loudness of the voice message being recorded: [`RecordingLevel`].
pub const RECORDING_EVENT: &str = "mostik://recording";
/// The recording reached Telemost's ten minutes (or its test sound ended): the interface stops it.
pub const RECORDING_LIMIT_EVENT: &str = "mostik://recording-limit";

/// The voice message a recording plays as before it is sent: `rec:<id>`.
const RECORDING_PREFIX: &str = "rec:";

/// How many recordings may wait to be sent: one in each field, more than anyone keeps. None is dropped to
/// make room (it would still show in its field): a new one is refused instead.
const KEPT_RECORDINGS: usize = 32;

/// The recordings not sent yet, the latest last, each with the session it was made in.
static RECORDINGS: Mutex<Vec<(u64, u64, Arc<Recording>)>> = Mutex::new(Vec::new());

/// The id of the next recording.
static NEXT_RECORDING: AtomicU64 = AtomicU64::new(1);

/// Recording `id` of session `generation`, if it is still kept.
pub(super) fn recording(generation: u64, id: u64) -> Option<Arc<Recording>> {
    let all = RECORDINGS.lock().ok()?;
    all.iter()
        .find(|(g, i, _)| *g == generation && *i == id)
        .map(|(.., r)| r.clone())
}

fn keep_recording(generation: u64, recording: Recording) -> u64 {
    let id = NEXT_RECORDING.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut all) = RECORDINGS.lock() {
        all.push((generation, id, Arc::new(recording)));
    }
    id
}

/// Forgets recording `id`: sent, or thrown away.
pub(super) fn forget_recording(id: u64) {
    if let Ok(mut all) = RECORDINGS.lock() {
        all.retain(|(_, i, _)| *i != id);
    }
    if let Ok(mut all) = KEPT_AUDIO.lock() {
        let name = format!("{RECORDING_PREFIX}{id}");
        all.retain(|(_, file, _)| *file != name);
    }
}

/// A voice message played to its end, or that could not play: [`VoiceEnded`].
pub const VOICE_EVENT: &str = "mostik://voice";

/// The largest voice message file downloaded: ten minutes of Opus speech is a few megabytes.
const VOICE_LIMIT: u64 = voice::FILE_LIMIT;

/// How many decoded voice messages are kept, so a pause, a seek or a second listen does not
/// download them again.
const KEPT: usize = 4;

/// How many samples the kept ones may take together, the latest always kept: about 64 MB, two
/// ten-minute messages (#63).
const KEPT_SAMPLES: usize = 32 * 1024 * 1024;

/// Held while a voice message decodes: one at a time, each in a process of its own (#63).
static DECODING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The decoded voice messages, the latest used last, each with the session it was downloaded in.
static KEPT_AUDIO: Mutex<Vec<(u64, String, Arc<Audio>)>> = Mutex::new(Vec::new());

/// Counts the clicks: a voice message that took long to download does not start after the user
/// has paused it or played another one.
static CLICKS: AtomicU64 = AtomicU64::new(0);

/// Held while a voice message starts and while a sign-out stops them all, so none starts after.
static STARTING: Mutex<()> = Mutex::new(());

fn kept(generation: u64, file_id: &str) -> Option<Arc<Audio>> {
    let mut all = KEPT_AUDIO.lock().ok()?;
    let i = all.iter().position(|(g, id, _)| *g == generation && id == file_id)?;
    // The latest used goes last, so the oldest goes first.
    let entry = all.remove(i);
    let audio = entry.2.clone();
    all.push(entry);
    Some(audio)
}

fn keep(generation: u64, file_id: &str, audio: Arc<Audio>) {
    if let Ok(mut all) = KEPT_AUDIO.lock() {
        all.retain(|(_, id, _)| id != file_id);
        all.push((generation, file_id.to_owned(), audio));
        let over = all.len().saturating_sub(KEPT);
        all.drain(..over);
        // The oldest go until the rest fit, the one just kept stays.
        while all.len() > 1 && all.iter().map(|(.., a)| a.samples.len()).sum::<usize>() > KEPT_SAMPLES {
            all.remove(0);
        }
    }
}

/// Sign-out: the voice message playing stops, one on its way does not start, and the decoded
/// ones are forgotten.
pub(super) fn forget() {
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    CLICKS.fetch_add(1, Ordering::SeqCst);
    voice::stop();
    if let Ok(mut all) = KEPT_AUDIO.lock() {
        all.clear();
    }
    recorder::cancel();
    if let Ok(mut all) = RECORDINGS.lock() {
        all.clear();
    }
}

/// Starts recording a voice message, stopping the one playing.
#[tauri::command]
pub fn start_recording(app: AppHandle) -> Result<Out<cmd::StartRecording>, String> {
    if RECORDINGS.lock().map_err(|e| e.to_string())?.len() >= KEPT_RECORDINGS {
        return Err(cmd::RECORDINGS_FULL.into());
    }
    CLICKS.fetch_add(1, Ordering::SeqCst);
    voice::stop();
    let levels = app.clone();
    recorder::start(
        move |level, ms| {
            let _ = levels.emit(RECORDING_EVENT, RecordingLevel { level, ms });
        },
        move || {
            let _ = app.emit(RECORDING_LIMIT_EVENT, ());
        },
    )
}

/// Stops the recording and keeps it for listening and sending; `None` when none was going on.
#[tauri::command]
pub fn stop_recording(state: tauri::State<'_, AppState>) -> Result<Out<cmd::StopRecording>, String> {
    let Some(recording) = recorder::stop() else {
        return Ok(None);
    };
    let recording = recording?;
    let (duration_ms, levels) = (recording.duration_ms, recording.levels.clone());
    let id = keep_recording(state.session.current(), recording);
    Ok(Some(RecordedVoice {
        id,
        duration_ms,
        levels,
    }))
}

/// Stops the recording and throws it away.
#[tauri::command]
pub fn cancel_recording() -> Out<cmd::CancelRecording> {
    recorder::cancel();
}

/// Forgets a recording that will not be sent.
#[tauri::command]
pub fn discard_recording(args: Args<cmd::DiscardRecording>) -> Out<cmd::DiscardRecording> {
    forget_recording(args);
}

/// Plays voice message `file_id` from `from_ms`, stopping the one playing. Returns its length in
/// milliseconds; when it ends by itself, [`VOICE_EVENT`] says so.
#[tauri::command]
pub async fn play_voice(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    args: Args<cmd::PlayVoice>,
) -> Result<Out<cmd::PlayVoice>, String> {
    let VoiceArgs {
        file_id,
        from_ms,
        duration_ms,
    } = args;
    let click = CLICKS.fetch_add(1, Ordering::SeqCst) + 1;
    // The one playing stops now, not once this one has come.
    voice::stop();
    // Read before the connection: a sign-out taking it away has renewed the session first.
    let generation = state.session.current();
    let live = live(&state).await?;
    let (audio, fresh) = match kept(generation, &file_id) {
        Some(audio) => (audio, false),
        None => {
            // A recording not sent yet plays from the file kept, the rest are downloaded.
            let bytes = match file_id.strip_prefix(RECORDING_PREFIX) {
                Some(id) => {
                    let id = id.parse().map_err(|_| "no such recording")?;
                    recording(generation, id).ok_or("no such recording")?.ogg.clone()
                }
                None => {
                    live.web
                        .fetch_file(&file_id, None, VOICE_LIMIT)
                        .await
                        .map_err(|e| web_error(&app, e))?
                        .0
                }
            };
            // No more than the message says it lasts, with a margin; ten minutes if it says nothing.
            let max_ms = match duration_ms {
                0 => voice::MAX_MS,
                ms => ms.saturating_add(2_000).min(voice::MAX_MS),
            };
            let _one = DECODING.lock().await;
            let audio = tauri::async_runtime::spawn_blocking(move || voice::decode_apart(bytes, max_ms))
                .await
                .map_err(|e| e.to_string())??;
            (Arc::new(audio), true)
        }
    };
    drop(live);
    let duration = audio.duration_ms();
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if !state.session.is_current(generation) {
        return Err("signed out".into());
    }
    if fresh {
        keep(generation, &file_id, audio.clone());
    }
    if CLICKS.load(Ordering::SeqCst) == click {
        let ended = VoiceEnded {
            file_id: file_id.clone(),
        };
        voice::play(&file_id, audio, from_ms.min(duration), move || {
            let _ = app.emit(VOICE_EVENT, &ended);
        });
    }
    Ok(duration)
}

/// Stops the voice message playing. Returns where it stopped, in milliseconds.
#[tauri::command]
pub fn stop_voice() -> Out<cmd::StopVoice> {
    CLICKS.fetch_add(1, Ordering::SeqCst);
    voice::stop().map(|(_, at)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_voice_messages_are_kept() {
        let audio = || Arc::new(Audio { samples: vec![] });
        for i in 0..KEPT {
            keep(1, &format!("f{i}"), audio());
        }
        // A listen makes it the latest: the oldest one goes instead.
        assert!(kept(1, "f0").is_some());
        keep(1, "new", audio());
        assert!(kept(1, "f0").is_some());
        assert!(kept(1, "f1").is_none());
        assert!(kept(1, "new").is_some());
        assert_eq!(KEPT_AUDIO.lock().unwrap().len(), KEPT);
        // Another session does not play what the previous one downloaded.
        assert!(kept(2, "new").is_none());
        forget();
        assert!(kept(1, "new").is_none());
        // Long ones push the oldest out sooner; the latest stays even alone over the budget.
        let long = |n| Arc::new(Audio { samples: vec![0; n] });
        keep(1, "a", long(KEPT_SAMPLES / 2));
        keep(1, "b", long(KEPT_SAMPLES / 2));
        keep(1, "c", long(1));
        assert!(kept(1, "a").is_none() && kept(1, "b").is_some() && kept(1, "c").is_some());
        keep(1, "huge", long(KEPT_SAMPLES + 1));
        assert!(kept(1, "huge").is_some());
        assert_eq!(KEPT_AUDIO.lock().unwrap().len(), 1);
        forget();
    }
}
