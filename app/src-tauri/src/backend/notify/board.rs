//! Which message the notification of each conversation is of: the next one takes its place, and it closes once that
//! message is read, in Mostik or on another device.

use std::collections::HashMap;

use crate::backend::{Mark, reaches};

#[derive(Default)]
pub(super) struct Board {
    /// The message of the notification of each conversation shown last, by the conversation.
    shown: HashMap<String, Mark>,
    /// The messages whose notifications wait for a photo, as they came.
    waiting: Vec<(String, Mark)>,
    /// How far each conversation is read: a notification of a message read already, the read having come
    /// before it (a chat fetched while it was read elsewhere), is not shown.
    read: HashMap<String, Mark>,
}

impl Board {
    /// The notification of message `at` of `conversation` is to show later: [`Board::take`] tells if it still is.
    pub(super) fn wait(&mut self, conversation: &str, at: Mark) {
        if self.read.get(conversation).is_some_and(|read| reaches(*read, at)) {
            return;
        }
        self.waiting.push((conversation.to_owned(), at));
    }

    /// The wait of message `at` is over. Returns whether it is still to be told of: not if it was read meanwhile.
    pub(super) fn take(&mut self, conversation: &str, at: Mark) -> bool {
        let found = self.waiting.iter().position(|(c, a)| c == conversation && *a == at);
        found.map(|i| self.waiting.remove(i)).is_some()
    }

    /// The notification of message `at` is on show, in place of the one `conversation` had.
    pub(super) fn show(&mut self, conversation: String, at: Mark) {
        self.shown.insert(conversation, at);
    }

    /// The user has read `conversation` up to `mark`. Returns whether its notification is to close.
    pub(super) fn read(&mut self, conversation: &str, mark: Mark) -> bool {
        // Only a mark that says how far: (0, 0) would take every message, later ones too. Joined with the one
        // known, so one with less in it (no time, or no number) takes back nothing.
        if mark != (0, 0) {
            let known = self.read.entry(conversation.to_owned()).or_insert(mark);
            *known = (known.0.max(mark.0), known.1.max(mark.1));
        }
        self.waiting.retain(|(c, at)| c != conversation || !reaches(mark, *at));
        let read = self.shown.get(conversation).is_some_and(|at| reaches(mark, *at));
        if read {
            self.shown.remove(conversation);
        }
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_closes_once_its_message_is_read() {
        let mut board = Board::default();
        board.show("a".into(), (50, 5));
        board.show("b".into(), (50, 5));
        // An older message read says nothing of the one shown.
        assert!(!board.read("a", (40, 4)));
        assert!(board.read("a", (50, 5)));
        // Closed already.
        assert!(!board.read("a", (60, 6)));
        // Another chat's own.
        assert!(board.read("b", (60, 6)));
    }

    /// A message read before its notification is asked for is not shown; a later one is.
    #[test]
    fn a_message_read_before_its_notification_is_not_shown() {
        let mut board = Board::default();
        assert!(!board.read("a", (50, 5)));
        board.wait("a", (50, 5));
        assert!(!board.take("a", (50, 5)));
        board.wait("a", (60, 6));
        assert!(board.take("a", (60, 6)));
    }

    #[test]
    fn two_messages_in_a_row_have_one_notification_of_the_last() {
        let mut board = Board::default();
        board.show("a".into(), (50, 5));
        board.show("a".into(), (60, 6));
        assert!(!board.read("a", (50, 5)));
        assert!(board.read("a", (60, 6)));
        assert!(board.shown.is_empty());
    }

    #[test]
    fn a_message_read_while_it_waits_for_its_photo_is_not_told_of() {
        let mut board = Board::default();
        for at in [(50, 5), (60, 6)] {
            board.wait("a", at);
        }
        board.wait("b", (50, 5));
        // Nothing to close yet.
        assert!(!board.read("a", (50, 5)));
        assert!(!board.take("a", (50, 5)));
        assert!(board.take("a", (60, 6)));
        assert!(board.take("b", (50, 5)));
        assert!(board.waiting.is_empty());
    }
}
