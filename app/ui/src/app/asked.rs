//! Asking a plugin for what it draws: the look of the messages ([`super::look`]) and what is behind them
//! ([`super::backdrop`]). The page asks as the user turns that on, as they change the plugin's settings or the theme, and
//! when the plugin said to ask again; one question at a time, and what it had before stays till there is an answer.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::state::Ctx;
use super::timers::on_visibility;
use crate::bridge::scene::Theme;
use crate::bridge::{PluginInfo, PluginsState};
use crate::i18n::Lang;

/// A plugin, under which approval of the user.
pub(super) type Of = (String, u64);

/// What a plugin drew, as it is on the page, and why there is none, or no newer one, though the user turned it on.
#[derive(Clone, PartialEq)]
pub struct Got<T> {
    /// Whose it is.
    of: Option<Of>,
    pub now: Option<T>,
    pub failed: Option<String>,
}

impl<T> Default for Got<T> {
    fn default() -> Self {
        Self {
            of: None,
            now: None,
            failed: None,
        }
    }
}

/// Who is asked, and all the answer depends on: the plugin's settings and what it is told.
#[derive(Clone, PartialEq)]
pub(super) struct Asked {
    pub of: Of,
    settings: Vec<String>,
    pub theme: Theme,
    /// The system asks for less motion.
    pub calm: bool,
    pub lang: Lang,
}

impl Asked {
    /// Of plugin `id`, the one the user turned on, while it `draws` that.
    pub fn new(
        plugins: &PluginsState,
        id: Option<&String>,
        draws: fn(&PluginInfo) -> bool,
        theme: Option<&Theme>,
        calm: bool,
        lang: Lang,
    ) -> Option<Self> {
        let id = id?;
        let p = plugins.plugins.iter().find(|p| p.id == *id && draws(p))?;
        let settings = p.settings.iter().map(|s| format!("{} {} {:?}", s.id, s.on, s.chosen));
        Some(Self {
            of: (id.clone(), p.install),
            settings: settings.collect(),
            theme: theme?.clone(),
            calm,
            lang,
        })
    }
}

/// What a plugin answered: what it draws, if anything, and in how many seconds to ask it again.
pub(super) struct Answer<T> {
    pub now: Option<T>,
    pub again: Option<f64>,
}

/// How long to wait before a plugin that did not answer is asked again, in seconds: others may be running.
const AGAIN: [f64; 3] = [2.0, 10.0, 60.0];

/// How long at the most till it is looked again whether it is time, in seconds.
const LOOK_AGAIN: f64 = 30.0;

/// Asks for what is `wanted` by `ask` as it changes, and puts the answers in `got`, each `shown` at once.
pub(super) fn ask_as_it_changes<T, F>(
    c: Ctx,
    wanted: Memo<Option<Asked>>,
    got: RwSignal<Got<T>>,
    ask: F,
    shown: fn(Ctx),
) where
    T: Clone + PartialEq + Send + Sync + 'static,
    F: AsyncFn(Asked) -> Result<Answer<T>, String> + 'static,
{
    let asking = Rc::new(Asking {
        c,
        wanted,
        got,
        ask,
        shown,
        next: Cell::new(false),
        now: Cell::new(false),
        due: Cell::new(f64::INFINITY),
        failed: Cell::new(0),
        timer: Cell::new(None),
    });
    on_visibility({
        let asking = asking.clone();
        move |_| asking.clone().ask_if_due()
    });
    Effect::new(move |_| {
        // Another plugin's goes at once, one the user approved anew included.
        let of = wanted.with(|w| w.as_ref().map(|w| w.of.clone()));
        if got.with_untracked(|g| g.failed.is_some() || g.of != of) {
            got.update(|g| {
                if g.of != of {
                    (g.of, g.now) = (of, None);
                }
                g.failed = None;
            });
            shown(c);
        }
        asking.again_in(None);
        asking.failed.set(0);
        asking.next.set(true);
        spawn_local(asking.clone().ask());
    });
}

/// The asking of one thing.
struct Asking<T: Send + Sync + 'static, F> {
    c: Ctx,
    wanted: Memo<Option<Asked>>,
    got: RwSignal<Got<T>>,
    ask: F,
    shown: fn(Ctx),
    /// There is something to ask for, and one is being asked.
    next: Cell<bool>,
    now: Cell<bool>,
    /// When to ask again, as `Date.now()` has it: as the plugin said, or after it failed so many times.
    due: Cell<f64>,
    failed: Cell<usize>,
    timer: Cell<Option<TimeoutHandle>>,
}

impl<T, F> Asking<T, F>
where
    T: Clone + PartialEq + Send + Sync + 'static,
    F: AsyncFn(Asked) -> Result<Answer<T>, String> + 'static,
{
    /// Asks again in so many seconds, in place of what was to be asked before; or not by itself.
    fn again_in(self: &Rc<Self>, secs: Option<f64>) {
        self.due
            .set(secs.map_or(f64::INFINITY, |s| js_sys::Date::now() + s * 1000.0));
        self.wait();
    }

    /// Looks whether it is time once it should be, and every so often till then: a timer does not count the time the
    /// computer slept.
    fn wait(self: &Rc<Self>) {
        let left = (self.due.get() - js_sys::Date::now()) / 1000.0;
        let timer = left.is_finite().then(|| {
            let asking = self.clone();
            let wait = Duration::from_secs_f64(left.clamp(0.0, LOOK_AGAIN) + 0.1);
            set_timeout_with_handle(move || asking.ask_if_due(), wait).ok()
        });
        if let Some(old) = self.timer.replace(timer.flatten()) {
            old.clear();
        }
    }

    /// Asks again once it is time, and the window is in sight: one that comes back into it looks here too.
    fn ask_if_due(self: Rc<Self>) {
        if js_sys::Date::now() < self.due.get() {
            self.wait();
        } else if !document().hidden() {
            self.again_in(None);
            self.next.set(true);
            spawn_local(self.ask());
        }
    }

    /// Asks for what is wanted, one question at a time: what changes meanwhile is asked for after it, once.
    async fn ask(self: Rc<Self>) {
        if self.now.replace(true) {
            return;
        }
        while self.next.replace(false) {
            let Some(asked) = self.wanted.get_untracked().filter(|_| self.c.live) else {
                break;
            };
            let answer = (self.ask)(asked.clone()).await;
            // An answer to what is not wanted any more is not taken.
            if self.next.get() || self.wanted.with_untracked(|w| w.as_ref() != Some(&asked)) {
                continue;
            }
            let again = self.take(asked.of, answer);
            self.again_in(again);
        }
        self.now.set(false);
    }

    /// Puts what plugin `of` answered on the page, and tells in how many seconds to ask it again.
    fn take(&self, of: Of, answer: Result<Answer<T>, String>) -> Option<f64> {
        let (now, failed, again) = match answer {
            Ok(answer) => {
                self.failed.set(0);
                (answer.now, None, answer.again)
            }
            Err(e) => {
                let again = AGAIN.get(self.failed.replace(self.failed.get() + 1)).copied();
                // The one before stays while it is asked again.
                let now = self.got.with_untracked(|g| g.now.clone()).filter(|_| again.is_some());
                (now, Some(e), again)
            }
        };
        let new = Got {
            of: Some(of),
            now,
            failed,
        };
        if self.got.with_untracked(|g| *g != new) {
            self.got.set(new);
            // At once: what follows the answer finds it on the page.
            (self.shown)(self.c);
        }
        again
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin is asked anew as what it is told of changes, and only for the thing it draws and the user turned on.
    #[test]
    fn a_plugin_is_asked_of_what_its_answer_depends_on() {
        let state = |on: bool, install| PluginsState {
            plugins: vec![PluginInfo {
                id: "org.example.a".into(),
                install,
                look: true,
                settings: vec![mostik_ipc::plugins::PluginSetting {
                    id: "tails".into(),
                    title: String::new(),
                    description: String::new(),
                    on,
                    choices: vec![],
                    chosen: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let theme = Theme::default();
        let ask = |state: &PluginsState, id: &str, draws: fn(&PluginInfo) -> bool, theme: Option<&Theme>| {
            Asked::new(state, Some(&id.to_owned()), draws, theme, false, Lang::En)
        };
        let look: fn(&PluginInfo) -> bool = |p| p.look;
        let now = ask(&state(true, 1), "org.example.a", look, Some(&theme));
        assert!(now.is_some());
        assert!(now == ask(&state(true, 1), "org.example.a", look, Some(&theme)));
        assert!(now != ask(&state(false, 1), "org.example.a", look, Some(&theme)));
        assert!(now != ask(&state(true, 2), "org.example.a", look, Some(&theme)));
        let dark = Theme {
            dark: true,
            ..Theme::default()
        };
        assert!(now != ask(&state(true, 1), "org.example.a", look, Some(&dark)));
        let id = "org.example.a".to_owned();
        for (calm, lang) in [(true, Lang::En), (false, Lang::Ru)] {
            let other = Asked::new(&state(true, 1), Some(&id), look, Some(&theme), calm, lang);
            assert!(other.is_some() && now != other);
        }
        // Not drawn by it, by one that is not there, before the theme is known, and with none turned on.
        assert!(ask(&state(true, 1), "org.example.a", |p| p.backdrop, Some(&theme)).is_none());
        assert!(ask(&state(true, 1), "org.example.b", look, Some(&theme)).is_none());
        assert!(ask(&state(true, 1), "org.example.a", look, None).is_none());
        assert!(Asked::new(&state(true, 1), None, look, Some(&theme), false, Lang::En).is_none());
    }
}
