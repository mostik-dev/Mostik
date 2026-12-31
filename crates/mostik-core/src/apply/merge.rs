//! A message known already that comes again: by push, on a page, or with a call that ended.
//!
//! Two rules: a push may lack what the known copy has (reactions, the number), see
//! [`merge_pushed`] and [`merge_page`]; a copy from the server lacks what this session knows
//! (who read it, the thread, the call length), see [`keep_known`].

use std::collections::{HashMap, HashSet, VecDeque};

use crate::model::*;

/// Push `m` of message `old`, loaded: in its place, with the reactions and the number the known
/// one has when the push comes without them (an edit does; reaction changes come as separate
/// events), and its thread details and readers.
pub fn merge_pushed(old: &mut Message, m: &Message) {
    let thread = match (m.thread.clone(), &old.thread) {
        (Some(mut t), Some(known)) => {
            t.keep_known(known);
            Some(t)
        }
        (t, known) => t.or_else(|| known.clone()),
    };
    let reactions = if m.reactions.is_empty() {
        std::mem::take(&mut old.reactions)
    } else {
        m.reactions.clone()
    };
    let seq_no = if m.seq_no == 0 { old.seq_no } else { m.seq_no };
    let mut fresh = Message {
        thread,
        reactions,
        seq_no,
        ..m.clone()
    };
    fresh.keep_reads(old);
    *old = fresh;
}

/// A message Telemost sent again, with the thread details and the call length this session
/// knows from `old`.
pub fn keep_known(mut m: Message, old: &[Message]) -> Message {
    let Some(known) = old.iter().find(|o| o.chat_id == m.chat_id && o.ts == m.ts) else {
        return m;
    };
    m.keep_reads(known);
    if let Some(t) = m.thread.as_mut()
        && let Some(known) = known.thread.as_ref()
    {
        t.keep_known(known);
    }
    if let Some(CallNote::Ended { seconds: s @ None, .. }) = m.call.as_mut()
        && let Some(CallNote::Ended {
            seconds: Some(lasted), ..
        }) = known.call
    {
        *s = Some(lasted);
    }
    m
}

/// The end of a group call with its length: Telemost reports the call ended, with its start,
/// a moment before the end note comes, which does not say how long it went.
pub fn with_call_length(mut m: Message, meeting: Option<&Meeting>) -> Message {
    let Some(meeting) = meeting.filter(|meeting| meeting.ended) else {
        return m;
    };
    let lasted = call_seconds(&m, Some(meeting.started));
    if let Some(CallNote::Ended {
        url, seconds: s @ None, ..
    }) = m.call.as_mut()
        && *url == meeting.url
    {
        *s = lasted;
    }
    m
}

/// A history page of messages (of a feed, or of one thread) in place of those there now, `now`,
/// given those there when it was asked for, `had`; `newest` is the time of its newest record,
/// deleted ones included. Each message is the page's copy, but what changed in the one there while
/// the page was on its way (its text, reactions, the important mark, its thread: a push is newer)
/// stays, and so does a message that came by push meanwhile, as it came; one `deleted` meanwhile
/// stays out; one that came meanwhile and is newer than the page stays, or it would be gone until
/// the next reconnection. `reacted` are the reactions pushes set meanwhile, the latest last.
pub fn merge_page(
    page: Vec<Message>,
    newest: Option<Timestamp>,
    now: Vec<Message>,
    had: &HashMap<Timestamp, Message>,
    deleted: &VecDeque<(ChatId, Timestamp)>,
    reacted: &[(ChatId, Timestamp, Vec<Reaction>)],
) -> Vec<Message> {
    let gone = |m: &Message| deleted.iter().any(|(chat, ts)| *chat == m.chat_id && *ts == m.ts);
    let newest = newest.or_else(|| page.iter().map(|m| m.ts).max());
    // A page may repeat a record.
    let mut taken = HashSet::new();
    let mut out: Vec<Message> = page
        .into_iter()
        .filter(|m| !gone(m) && taken.insert(m.ts))
        .map(|mut m| match (now.iter().find(|o| o.ts == m.ts), had.get(&m.ts)) {
            // Came by push meanwhile: as it came, with what a push may lack (an edit comes without
            // reactions or a sequence number) taken from the page, as `merge_pushed` does;
            // reactions a push set since, even to none, from that push.
            (Some(known), None) => {
                let mut known = known.clone();
                if known.reactions.is_empty() {
                    known.reactions = reacted
                        .iter()
                        .rev()
                        .find(|(chat, ts, _)| *chat == known.chat_id && *ts == known.ts)
                        .map_or_else(|| std::mem::take(&mut m.reactions), |(_, _, r)| r.clone());
                }
                if known.seq_no == 0 {
                    known.seq_no = m.seq_no;
                }
                match (known.thread.as_mut(), m.thread.take()) {
                    (Some(known), Some(page)) => known.join_page(page),
                    (None, page) => known.thread = page,
                    (Some(_), None) => {}
                }
                known.keep_reads(&m);
                known
            }
            (Some(known), Some(before)) if before != known => {
                let known = known.clone();
                let mut m = keep_known(m, &now);
                if known.text != before.text
                    || known.edited != before.edited
                    || known.personal_mention != before.personal_mention
                {
                    (m.text, m.edited) = (known.text, known.edited);
                    m.personal_mention = known.personal_mention;
                }
                if known.reactions != before.reactions {
                    m.reactions = known.reactions;
                }
                if known.important != before.important {
                    m.important = known.important;
                }
                // A thread begun or grown meanwhile: its summary came with the reply. Who replied,
                // learned meanwhile without a reply, goes with the page's summary (`keep_known`).
                let summary = |t: &Option<ThreadSummary>| t.as_ref().map(|t| (t.reply_count, t.last_reply_ts));
                if summary(&known.thread) != summary(&before.thread) {
                    m.thread = known.thread;
                }
                m
            }
            _ => keep_known(m, &now),
        })
        .collect();
    let came: Vec<Message> = now
        .into_iter()
        .filter(|m| !had.contains_key(&m.ts) && newest.is_none_or(|n| m.ts > n) && !gone(m))
        .filter(|m| !out.iter().any(|p| p.ts == m.ts))
        .collect();
    out.extend(came);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::message;

    fn m(ts: Timestamp, text: &str) -> Message {
        message("c", ts, 0, "u", text)
    }

    #[test]
    fn a_record_repeated_in_a_page_comes_once() {
        let page = vec![m(100, "a"), m(200, "b"), m(200, "b")];
        let out = merge_page(page, None, vec![], &HashMap::new(), &VecDeque::new(), &[]);
        assert_eq!(out, [m(100, "a"), m(200, "b")]);
    }

    fn reacted_one() -> Vec<Reaction> {
        vec![Reaction {
            kind: 100102,
            emoji: "👍".into(),
            count: 1,
            mine: true,
            users: vec![],
        }]
    }

    fn thread(reply_count: u32, last_reply_ts: Timestamp, participants: &[&str]) -> ThreadSummary {
        ThreadSummary {
            reply_count,
            last_reply_ts,
            participants: participants.iter().map(|u| UserId((*u).into())).collect(),
        }
    }

    fn reads(count: u32) -> Option<Reads> {
        Some(Reads {
            count,
            recent: vec![],
            peer_seen: None,
        })
    }

    fn ended(ts: Timestamp, seconds: Option<u64>) -> Message {
        Message {
            call: Some(CallNote::Ended {
                url: "room".into(),
                reason: None,
                seconds,
            }),
            ..m(ts, "")
        }
    }

    /// An edit pushed without reactions or a number keeps those of the known copy, its readers and
    /// the people of its thread; what the push has replaces the known.
    #[test]
    fn a_push_keeps_what_it_lacks_from_the_known_message() {
        let mut old = Message {
            reactions: reacted_one(),
            seq_no: 7,
            thread: Some(thread(3, 50, &["anna"])),
            reads: reads(2),
            ..m(10, "old")
        };
        let edit = Message {
            edited: true,
            thread: Some(thread(3, 50, &[])),
            ..m(10, "edited")
        };
        merge_pushed(&mut old, &edit);
        assert_eq!((old.text.as_str(), old.edited, old.seq_no), ("edited", true, 7));
        assert_eq!(old.reactions, reacted_one());
        assert_eq!(old.thread, Some(thread(3, 50, &["anna"])));
        assert_eq!(old.reads, reads(2));
        // A push with its own reactions and number: those, and the thread of the known one when
        // it has none.
        let push = Message {
            reactions: reacted_one().into_iter().map(|r| Reaction { count: 2, ..r }).collect(),
            seq_no: 9,
            ..m(10, "again")
        };
        let mut known = old.clone();
        merge_pushed(&mut known, &push);
        assert_eq!((known.seq_no, known.reactions[0].count), (9, 2));
        assert_eq!(known.thread, Some(thread(3, 50, &["anna"])));
    }

    /// A copy from the server takes the readers, the people of the thread and the call length this
    /// session knows; a message not known stays as it came.
    #[test]
    fn a_server_copy_keeps_what_the_session_knows() {
        let known = Message {
            reads: reads(4),
            thread: Some(thread(2, 50, &["anna"])),
            ..ended(10, Some(30))
        };
        let copy = Message {
            thread: Some(thread(5, 40, &[])),
            ..ended(10, None)
        };
        let out = keep_known(copy, std::slice::from_ref(&known));
        assert_eq!(out.reads, reads(4));
        // The copy is older than the count known: the smaller count, the known people.
        assert_eq!(out.thread, Some(thread(2, 40, &["anna"])));
        assert_eq!(
            out,
            Message {
                thread: out.thread.clone(),
                ..known.clone()
            }
        );
        let other = ended(20, None);
        assert_eq!(keep_known(other.clone(), &[known]), other);
    }

    /// The end note of a group call takes its length from the meeting that ended, not from one
    /// going on or of another link.
    #[test]
    fn a_call_end_takes_its_length_from_the_meeting_that_ended() {
        let meeting = |url: &str, ended| Meeting {
            chat_id: ChatId("c".into()),
            url: url.into(),
            started: 100_000_000,
            participants: 0,
            ended,
            version: None,
        };
        let length = |m: Message| match m.call {
            Some(CallNote::Ended { seconds, .. }) => seconds,
            _ => None,
        };
        let note = ended(130_000_000, None);
        assert_eq!(
            length(with_call_length(note.clone(), Some(&meeting("room", true)))),
            Some(30)
        );
        assert_eq!(
            length(with_call_length(note.clone(), Some(&meeting("room", false)))),
            None
        );
        assert_eq!(
            length(with_call_length(note.clone(), Some(&meeting("other", true)))),
            None
        );
        assert_eq!(length(with_call_length(note, None)), None);
        // A length Telemost told stays.
        let told = ended(130_000_000, Some(5));
        assert_eq!(length(with_call_length(told, Some(&meeting("room", true)))), Some(5));
    }

    /// A thread that only learned who replied while the page was on its way takes the page's count and
    /// last reply, which may be newer, with the people known; one grown meanwhile keeps its own.
    #[test]
    fn a_page_takes_the_thread_count_unless_a_reply_came_on_its_way() {
        let with = |t: ThreadSummary| Message {
            thread: Some(t),
            ..m(10, "parent")
        };
        let had: HashMap<_, _> = [(10, with(thread(3, 50, &[])))].into();
        let out = merge_page(
            vec![with(thread(4, 60, &[]))],
            None,
            vec![with(thread(3, 50, &["anna", "boris"]))],
            &had,
            &Default::default(),
            &[],
        );
        assert_eq!(out[0].thread, Some(thread(4, 60, &["anna", "boris"])));
        let out = merge_page(
            vec![with(thread(4, 60, &[]))],
            None,
            vec![with(thread(5, 70, &["vera"]))],
            &had,
            &Default::default(),
            &[],
        );
        assert_eq!(out[0].thread, Some(thread(5, 70, &["vera"])));
    }

    /// A parent that came by a push meanwhile, an edit without its thread, then got a reply: the count of that
    /// reply alone does not stand for the page's, and a page from before it lacks it.
    #[test]
    fn a_reply_to_a_parent_just_pushed_keeps_the_count_of_the_page() {
        let with = |t: ThreadSummary| Message {
            thread: Some(t),
            ..m(10, "parent")
        };
        let merged = |page: ThreadSummary, known: ThreadSummary| {
            let none = HashMap::new();
            merge_page(
                vec![with(page)],
                None,
                vec![with(known)],
                &none,
                &Default::default(),
                &[],
            )[0]
            .thread
            .clone()
        };
        let pushed = || thread(1, 70, &["vera"]);
        assert_eq!(merged(thread(5, 60, &[]), pushed()), Some(thread(6, 70, &["vera"])));
        assert_eq!(
            merged(thread(6, 80, &["anna"]), pushed()),
            Some(thread(6, 80, &["vera", "anna"]))
        );
        assert_eq!(merged(thread(5, 60, &[]), thread(6, 70, &[])), Some(thread(6, 70, &[])));
    }

    /// The page replaces what was there, but what came or changed while it was on its way stays,
    /// and what was deleted meanwhile does not come back.
    #[test]
    fn a_page_keeps_what_came_or_changed_on_its_way() {
        // Asked for with 10 and 20 there; meanwhile 20 is edited, 30 comes by push, 15 is deleted,
        // and 5, older than the page, was never there.
        let had: HashMap<_, _> = [(10, m(10, "a")), (20, m(20, "b"))].into();
        let now = vec![m(10, "a"), m(20, "b edited"), m(30, "new"), m(5, "stray")];
        let page = vec![m(10, "a"), m(15, "gone"), m(20, "b")];
        let deleted: VecDeque<_> = [(ChatId("c".into()), 15)].into();
        let out = merge_page(page, Some(25), now, &had, &deleted, &[]);
        let got: Vec<(Timestamp, &str)> = out.iter().map(|m| (m.ts, m.text.as_str())).collect();
        assert_eq!(got, [(10, "a"), (20, "b edited"), (30, "new")]);
        // Pushed while the page was on its way, then edited: the pushed copy stays. A reaction
        // added meanwhile stays, while the page brings the text edited elsewhere before.
        let had: HashMap<_, _> = [(20, m(20, "old"))].into();
        let mut reacted = m(20, "old");
        reacted.reactions = reacted_one();
        let now = vec![m(30, "new, edited"), reacted];
        let page = vec![m(20, "fresh"), m(30, "new")];
        let out = merge_page(page, None, now, &had, &Default::default(), &[]);
        let got: Vec<(Timestamp, &str, usize)> =
            out.iter().map(|m| (m.ts, m.text.as_str(), m.reactions.len())).collect();
        assert_eq!(got, [(20, "fresh", 1), (30, "new, edited", 0)]);
        // An edit pushed while the first page was on its way comes without reactions or a sequence
        // number: the edited text stays, they come from the page.
        let mut paged = m(30, "new");
        paged.reactions = reacted_one();
        paged.seq_no = 7;
        let out = merge_page(
            vec![paged.clone()],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[],
        );
        let got: Vec<(&str, usize, u64)> = out
            .iter()
            .map(|m| (m.text.as_str(), m.reactions.len(), m.seq_no))
            .collect();
        assert_eq!(got, [("new, edited", 1, 7)]);
        // Its last reaction taken off by a push meanwhile: none, not the page's.
        let out = merge_page(
            vec![paged],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[(ChatId("c".into()), 30, vec![])],
        );
        assert!(out[0].reactions.is_empty());
        // Set by a push before the message itself came: those, not the page's (none here).
        let out = merge_page(
            vec![m(30, "new")],
            None,
            vec![m(30, "new, edited")],
            &Default::default(),
            &Default::default(),
            &[(ChatId("c".into()), 30, reacted_one())],
        );
        assert_eq!(out[0].reactions.len(), 1);
        // A deleted record newer than any message still bounds the page: an older stray stays out.
        let out = merge_page(
            vec![],
            Some(40),
            vec![m(30, "older")],
            &Default::default(),
            &Default::default(),
            &[],
        );
        assert!(out.is_empty());
    }

    #[test]
    fn a_page_keeps_personal_mention_changes_from_edits_in_flight() {
        let original = Message {
            personal_mention: true,
            edited: true,
            ..m(20, "@Ivan")
        };
        let had = [(20, original.clone())].into();
        // Even the same visible text can be changed to a manually typed name.
        for text in ["removed", "@Ivan"] {
            let edited = Message {
                edited: true,
                ..m(20, text)
            };
            let out = merge_page(
                vec![original.clone()],
                None,
                vec![edited],
                &had,
                &Default::default(),
                &[],
            );
            assert_eq!(out[0].text, text);
            assert!(!out[0].personal_mention);
        }
    }
}
