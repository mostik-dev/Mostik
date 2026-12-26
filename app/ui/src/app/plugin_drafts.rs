//! What is typed in the fields of plugins' own chats and has not gone: it is there when the user comes back
//! from another chat. In memory only, while the session lasts.

use std::collections::HashMap;

/// A field of a plugin's chat: the plugin, and whether it is the one of a thread's pane.
pub(super) type Place = (String, bool);

/// The conversation a field writes in; `None` for a new one, or in a chat without conversations.
type To = Option<String>;

#[derive(Default)]
pub struct PluginDrafts {
    texts: HashMap<(Place, To), String>,
    /// The conversation each field showed last.
    shown: HashMap<Place, To>,
}

impl PluginDrafts {
    pub(super) fn get(&self, place: &Place, to: &To) -> Option<&str> {
        self.texts.get(&(place.clone(), to.clone())).map(String::as_str)
    }

    /// Keeps `text`; an empty one is no draft.
    pub(super) fn set(&mut self, place: &Place, to: &To, text: String) {
        let key = (place.clone(), to.clone());
        match text.is_empty() {
            true => self.texts.remove(&key),
            false => self.texts.insert(key, text),
        };
    }

    /// `text` went: it is no draft any more, unless something else is typed there by now.
    pub(super) fn went(&mut self, place: &Place, to: &To, text: &str) {
        if self.get(place, to) == Some(text) {
            self.set(place, to, String::new());
        }
    }

    /// `text` did not go: a draft again, unless something else is typed there by now.
    pub(super) fn put_back(&mut self, place: &Place, to: &To, text: &str) {
        self.texts
            .entry((place.clone(), to.clone()))
            .or_insert_with(|| text.to_owned());
    }

    /// The field `place` shows conversation `to`.
    pub(super) fn show(&mut self, place: &Place, to: &To) {
        self.shown.insert(place.clone(), to.clone());
    }

    /// The conversation field `place` was left in, when a draft waits there.
    pub(super) fn left_in(&self, place: &Place) -> Option<To> {
        let to = self.shown.get(place)?;
        self.get(place, to).map(|_| to.clone())
    }

    /// Conversations other than `live` are gone from field `place`, with what was typed in them.
    pub(super) fn keep_conversations(&mut self, place: &Place, live: &[String]) {
        self.texts
            .retain(|(p, to), _| p != place || to.as_ref().is_none_or(|k| live.contains(k)));
    }

    /// Plugins for which `there` is false are gone, with what was typed for them.
    pub(crate) fn keep_plugins(&mut self, there: impl Fn(&str) -> bool) {
        self.texts.retain(|((id, _), _), _| there(id));
        self.shown.retain(|(id, _), _| there(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(key: &str) -> To {
        Some(key.to_owned())
    }

    /// The user leaves a plugin's chat with a text typed and comes back: it is there, in its conversation.
    #[test]
    fn a_draft_waits_in_its_conversation() {
        let mut d = PluginDrafts::default();
        let (chat, pane): (Place, Place) = (("a".into(), false), ("a".into(), true));
        d.show(&chat, &to("one"));
        assert_eq!(d.left_in(&chat), None);
        d.set(&chat, &to("one"), "text".into());
        assert_eq!(d.left_in(&chat), Some(to("one")));
        assert_eq!(d.get(&chat, &to("one")), Some("text"));
        assert_eq!((d.get(&chat, &None), d.get(&pane, &to("one"))), (None, None));
        // Left in another one, with nothing typed there.
        d.show(&chat, &None);
        assert_eq!(d.left_in(&chat), None);
        // Emptied, it is no draft.
        d.set(&chat, &to("one"), String::new());
        assert_eq!(d.get(&chat, &to("one")), None);
    }

    #[test]
    fn a_text_that_went_is_no_draft_and_one_that_did_not_is() {
        let mut d = PluginDrafts::default();
        let chat: Place = ("a".into(), false);
        d.set(&chat, &None, "text".into());
        d.went(&chat, &None, "text");
        assert_eq!(d.get(&chat, &None), None);
        d.put_back(&chat, &None, "text");
        assert_eq!(d.get(&chat, &None), Some("text"));
        // Something else typed meanwhile stays.
        d.set(&chat, &None, "new".into());
        d.went(&chat, &None, "text");
        d.put_back(&chat, &None, "text");
        assert_eq!(d.get(&chat, &None), Some("new"));
    }

    #[test]
    fn drafts_go_with_their_conversation_and_plugin() {
        let mut d = PluginDrafts::default();
        let (a, b): (Place, Place) = (("a".into(), false), ("b".into(), false));
        for place in [&a, &b] {
            d.set(place, &None, "new".into());
            d.set(place, &to("one"), "text".into());
        }
        d.keep_conversations(&a, &["two".into()]);
        assert_eq!((d.get(&a, &to("one")), d.get(&a, &None)), (None, Some("new")));
        assert_eq!(d.get(&b, &to("one")), Some("text"));
        d.keep_plugins(|id| id == "a");
        assert_eq!((d.get(&b, &None), d.get(&a, &None)), (None, Some("new")));
    }
}
