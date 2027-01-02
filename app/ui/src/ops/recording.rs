//! Recording a voice message, as Slack records an audio clip: the microphone button of a field starts it,
//! a bar over the field shows the time and the loudness, "Done" keeps the recording in the field to
//! listen to and send with the message, "Discard" throws it away. The backend records (see
//! `bridge::start_recording`); one recording at a time.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_ipc::{RecordedVoice, RecordingLevel};

use crate::app::Ctx;
use crate::app::drafts::DraftKey;
use crate::bridge;
use crate::i18n::tr;

/// Bars of the live loudness while recording.
pub const LIVE_BARS: usize = 48;
/// Shorter than this it is a slip of the mouse, not a message: it is thrown away.
const SHORTEST_MS: u64 = 500;

/// The voice message being recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    /// The field it goes to.
    pub key: DraftKey,
    /// Its length so far, as the backend tells.
    pub ms: u64,
    /// The latest loudness levels, oldest first, at most [`LIVE_BARS`].
    pub levels: Vec<u8>,
    /// Asked to start or to stop, the backend not answered yet.
    pub waiting: bool,
}

/// Whether a voice message can be recorded now: in the app, and none is being recorded.
pub fn can_start(c: Ctx) -> bool {
    c.live && c.recording.with_untracked(Option::is_none)
}

/// Starts recording a voice message for field `key`. One already kept there gives way to it.
pub fn start(c: Ctx, key: DraftKey) {
    if !can_start(c) {
        return;
    }
    discard(c, &key);
    c.recording.set(Some(Recording {
        key: key.clone(),
        ms: 0,
        levels: Vec::new(),
        waiting: true,
    }));
    spawn_local(async move {
        let result = bridge::start_recording().await;
        match result {
            Ok(()) => c.recording.update(|r| {
                if let Some(r) = r.as_mut().filter(|r| r.key == key) {
                    r.waiting = false;
                }
            }),
            Err(e) => {
                c.recording.set(None);
                crate::ops::failed(c, tr().err_recording, e);
            }
        }
    });
}

/// The loudness the backend heard.
pub fn level(c: Ctx, heard: RecordingLevel) {
    c.recording.update(|r| {
        if let Some(r) = r.as_mut() {
            r.ms = heard.ms;
            r.levels.push(heard.level.min(15));
            let over = r.levels.len().saturating_sub(LIVE_BARS);
            r.levels.drain(..over);
        }
    });
}

/// Stops the recording and keeps it in its field, to listen to and send.
pub fn stop(c: Ctx) {
    let Some(key) = c
        .recording
        .with_untracked(|r| r.as_ref().filter(|r| !r.waiting).map(|r| r.key.clone()))
    else {
        return;
    };
    c.recording.update(|r| {
        if let Some(r) = r.as_mut() {
            r.waiting = true;
        }
    });
    spawn_local(async move {
        let result = bridge::stop_recording().await;
        c.recording.set(None);
        match result {
            Ok(Some(voice)) if voice.duration_ms < SHORTEST_MS => {
                let _ = bridge::discard_recording(voice.id).await;
            }
            Ok(Some(voice)) => {
                c.pending_voice.update(|all| {
                    all.insert(key, voice);
                });
            }
            Ok(None) => {}
            Err(e) => crate::ops::failed(c, tr().err_recording, e),
        }
    });
}

/// Stops the recording and throws it away.
pub fn cancel(c: Ctx) {
    if c.recording.with_untracked(Option::is_none) {
        return;
    }
    c.recording.set(None);
    if c.live {
        spawn_local(async move {
            let _ = bridge::cancel_recording().await;
        });
    }
}

/// Throws away the voice message kept in field `key`.
pub fn discard(c: Ctx, key: &DraftKey) {
    let Some(voice) = c.pending_voice.try_update(|all| all.remove(key)).flatten() else {
        return;
    };
    forget(c, voice.id);
}

/// Takes the voice message kept in field `key`, to send.
pub fn take(c: Ctx, key: &DraftKey) -> Option<RecordedVoice> {
    c.pending_voice.try_update(|all| all.remove(key)).flatten()
}

/// The backend forgets recording `id`, which will not be sent; its player stops if it plays.
pub fn forget(c: Ctx, id: u64) {
    let name = file_id(id);
    if c.voice
        .with_untracked(|v| v.as_ref().is_some_and(|v| v.file_id == name))
    {
        c.voice.set(None);
        spawn_local(async move {
            let _ = bridge::stop_voice().await;
        });
    }
    if c.live {
        spawn_local(async move {
            let _ = bridge::discard_recording(id).await;
        });
    }
}

/// The voice message a recording plays as before it is sent.
pub fn file_id(id: u64) -> String {
    format!("rec:{id}")
}

/// A recording as a voice message, for its player.
pub fn as_voice(v: &RecordedVoice) -> mostik_core::Voice {
    mostik_core::Voice {
        file_id: file_id(v.id),
        duration_ms: v.duration_ms,
        waveform: v.levels.clone(),
        text: String::new(),
        recognized: false,
    }
}

/// Another chat or thread opened while recording: the recording stops and stays in its field, so the
/// microphone is not left on out of sight.
pub fn watch(c: Ctx) {
    Effect::new(move |_| {
        let (chat, thread) = (c.current.get(), c.thread.get());
        // The chat's field is in sight in its chat, a thread's field while its thread is open.
        let away = c.recording.with_untracked(|r| {
            r.as_ref().is_some_and(|r| match &r.key {
                DraftKey::Chat(of) => *of != chat,
                key => *key != DraftKey::field(chat.clone(), thread),
            })
        });
        if away {
            stop(c);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_levels_keep_the_latest() {
        let c = crate::ops::test_ctx();
        let key = DraftKey::Chat(mostik_core::ChatId("c".into()));
        c.recording.set(Some(Recording {
            key,
            ms: 0,
            levels: Vec::new(),
            waiting: false,
        }));
        for i in 0..(LIVE_BARS as u64 + 5) {
            level(c, RecordingLevel { level: 20, ms: i * 60 });
        }
        let now = c.recording.get_untracked().unwrap();
        assert_eq!(now.levels.len(), LIVE_BARS);
        assert!(now.levels.iter().all(|&l| l == 15));
        assert_eq!(now.ms, (LIVE_BARS as u64 + 4) * 60);
    }

    #[test]
    fn a_recording_plays_as_a_voice_message() {
        let v = RecordedVoice {
            id: 7,
            duration_ms: 1200,
            levels: vec![1, 2],
        };
        let voice = as_voice(&v);
        assert_eq!(voice.file_id, "rec:7");
        assert_eq!((voice.duration_ms, voice.waveform), (1200, vec![1, 2]));
    }
}
