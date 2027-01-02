use serde_json::json;

use super::*;
use crate::scene::Inks;

mod samples {
    use super::*;
    include!("samples.rs");
}

fn theme() -> Theme {
    let ink = |v| Color::rgb(v);
    Theme {
        dark: true,
        ground: ink(0x1a1d21),
        surface: ink(0x2a2d30),
        accent: ink(0x1f3a4d),
        main: ink(0x1164a3),
        side: ink(0x19171d),
        border: ink(0x35373b),
        inks: Inks::of([0xd1d2d3, 0xf8f8f8, 0xababad, 0x4fb3e3, 0xe8912d, 0xf08aa6].map(ink)),
    }
}

fn kinds() -> Vec<Kind> {
    Kind::all().collect()
}

fn bubbles() -> Look {
    samples::bubbles(&theme(), &kinds())
}

/// The look changed: every message of the kinds `of` is.
fn with(mut look: Look, of: fn(&Kind) -> bool, change: fn(&mut Message)) -> Look {
    let old = std::mem::take(&mut look.messages);
    look.of = kinds()
        .iter()
        .map(|k| {
            let mut m = old[usize::from(look.of[k.place()])].clone();
            if of(k) {
                change(&mut m);
            }
            look.messages.push(m);
            (look.messages.len() - 1) as u8
        })
        .collect();
    look
}

fn line_of(m: &mut Message, of: fn(&Item) -> bool) -> &mut Vec<Item> {
    &mut m.lines.iter_mut().find(|l| l.items.iter().any(of)).unwrap().items
}

const NAME: fn(&Item) -> bool = |i| matches!(i, Item::Name { .. });
const TIME: fn(&Item) -> bool = |i| matches!(i, Item::Time { .. });
const CHECK: fn(&Item) -> bool = |i| matches!(i, Item::Check { .. });

fn unnamed(m: &mut Message) {
    for l in &mut m.lines {
        l.items.retain(|i| !NAME(i));
    }
}

#[test]
fn every_kind_has_its_place() {
    for (i, k) in Kind::all().enumerate() {
        assert_eq!(k.place(), i, "{k:?}");
        assert!(!(k.own && k.bot) && (k.own || k.read.is_none()));
    }
    let all = kinds();
    assert!(all.iter().enumerate().all(|(i, k)| !all[..i].contains(k)));
}

#[test]
fn a_plugin_computes_a_whole_look() {
    for look in [bubbles(), samples::log(&theme(), &kinds())] {
        assert_eq!(look.problem(), None);
        let json = serde_json::to_string(&look).unwrap();
        assert_eq!(serde_json::from_str::<Look>(&json).unwrap(), look);
        assert!(json.len() < 64 * 1024, "{}", json.len());
    }
    let look = bubbles();
    let of = |own, direct| {
        look.draws(Kind {
            own,
            direct,
            ..Kind::default()
        })
        .unwrap()
        .1
    };
    assert_eq!(of(true, false).side(), Some(Side::End));
    assert_eq!(of(false, false).side(), Some(Side::Start));
    assert_eq!(of(false, true).side(), Some(Side::Start));
    assert!(look.by_reads());
    let log = samples::log(&theme(), &kinds());
    assert_eq!(
        (log.messages.len(), log.messages[0].side(), log.by_reads()),
        (1, None, false)
    );
}

#[test]
fn it_is_always_seen_who_wrote_a_message() {
    let any = |_: &Kind| true;
    // On its sides a chat with one person needs no names; one of several people does, and so does a bot.
    assert_eq!(with(bubbles(), |k| !k.bot && k.direct, unnamed).problem(), None);
    assert!(
        with(bubbles(), |k| !k.own && !k.direct && k.first, unnamed)
            .problem()
            .is_some()
    );
    assert!(with(bubbles(), |k| k.bot && k.first, unnamed).problem().is_some());
    // Nor are they on their sides where the room on the other one is not to be seen, or some of what was written is not
    // there.
    assert!(
        with(bubbles(), |k| k.own && !k.first, |m| m.columns[0] = Column::Rest(4))
            .problem()
            .is_some()
    );
    assert!(
        with(
            bubbles(),
            |k| k.own && k.content == Content::Other,
            |m| {
                m.columns.push(Column::Rest(0));
            }
        )
        .problem()
        .is_some()
    );
    // One that goes on a group with no name is where the group begins.
    let mut named = with(bubbles(), any, |m| {
        if !m.named() {
            m.rows[0] = Row::Fit;
            m.lines.push(Line {
                items: vec![Item::Name { ink: Ink::Author }],
                at: At::Cell(Cell::at(m.parts[0].cell.across[0], 0)),
                ..Line::default()
            });
        }
    });
    assert_eq!(named.problem(), None);
    named = with(named, |k| k.own && !k.first, unnamed);
    assert_eq!(named.problem(), None);
    let moved = with(named, |k| k.own && !k.first, |m| m.columns[0] = Column::Px(4));
    assert!(moved.problem().is_some());
}

/// The sides tell whose a message is by themselves: in a narrow chat too, by more than the room of a picture that is there
/// for some of them only, and by where it stands in its place.
#[test]
fn a_side_is_seen() {
    let theirs = |k: &Kind| k.direct && !k.own;
    let nameless = || with(bubbles(), |k| !k.bot && k.direct, unnamed);
    let farther = |m: &mut Message| (m.columns[0], m.columns[3]) = (Column::Px(48), Column::Px(0));
    let faced = |m: &mut Message| {
        m.face = Some(Face {
            cell: Cell::of([0, 1], [0, m.rows.len() as u8]),
            size: 32,
            ..Face::default()
        });
    };
    assert_eq!(nameless().problem(), None);
    let seen = |look: &Look| {
        let p = look.problem();
        assert!(p.is_none_or(|p| p.starts_with("without names")), "{p:?}");
        p.is_none()
    };
    // Theirs away from the left edge, all or some of them; the user's own away from the right one.
    assert!(!seen(&with(nameless(), theirs, farther)));
    assert!(!seen(&with(
        nameless(),
        |k| k.direct && !k.own && k.content == Content::Other,
        farther
    )));
    let own = with(
        nameless(),
        |k| k.direct && k.own,
        |m| (m.columns[1], m.columns[3]) = (Column::Px(0), Column::Px(48)),
    );
    assert!(!seen(&own));
    // A picture makes up for its room where every group has one.
    let some = with(
        with(nameless(), theirs, farther),
        |k| k.direct && !k.own && k.last && !k.bot,
        faced,
    );
    assert!(!seen(&some));
    assert!(seen(&with(some, |k| k.direct && !k.own && k.last, faced)));
    let ends = with(nameless(), theirs, |m| {
        m.parts.iter_mut().for_each(|p| p.x = Align::End)
    });
    assert!(!seen(&ends));
}

#[test]
fn a_mark_tells_the_truth_and_moves_nothing() {
    let own_unread = |k: &Kind| k.own && k.read == Some(false);
    let two = |m: &mut Message| {
        for i in line_of(m, CHECK) {
            if let Item::Check { mark, .. } = i {
                *mark = Mark::Two;
            }
        }
    };
    assert!(with(bubbles(), own_unread, two).problem().is_some());
    assert!(with(bubbles(), |k| k.own && k.read.is_none(), two).problem().is_some());
    let none = |m: &mut Message| {
        for i in line_of(m, CHECK) {
            if let Item::Check { mark, .. } = i {
                *mark = Mark::None;
            }
        }
    };
    assert_eq!(with(bubbles(), own_unread, none).problem(), None);
    // By another's message there is none.
    assert!(
        with(
            bubbles(),
            |k| !k.own,
            |m| line_of(m, TIME).push(Item::Check {
                mark: Mark::One,
                ink: Ink::Of(Color::default())
            })
        )
        .problem()
        .is_some()
    );
    // As a message is read its colours may change: nothing of its place, nor what is there of it.
    let read = |k: &Kind| k.read == Some(true);
    assert_eq!(
        with(bubbles(), read, |m| {
            for p in &mut m.panels {
                p.fill = Some(Ground::new([0x204020, 0x202040].map(Color::rgb), 90));
            }
        })
        .problem(),
        None
    );
    let moves: [fn(&mut Message); 5] = [
        |m| m.space = [2, 2],
        |m| m.rows[0] = Row::Px(9),
        |m| line_of(m, CHECK).retain(|i| !CHECK(i)),
        |m| m.panels.clear(),
        |m| {
            for p in m.panels.iter_mut().filter(|p| p.shape.is_some()) {
                p.fill = None;
            }
        },
    ];
    for (i, change) in moves.into_iter().enumerate() {
        assert!(with(bubbles(), read, change).problem().is_some(), "move {i}");
    }
}

#[test]
fn nothing_of_a_message_is_left_out_or_covered() {
    let cases: [fn(&mut Message); 26] = [
        |m| {
            m.parts.pop();
        },
        |m| m.parts.push(m.parts[0]),
        |m| line_of(m, TIME).retain(|i| !TIME(i)),
        |m| {
            let i = line_of(m, TIME)[0];
            line_of(m, TIME).push(i);
        },
        // Two in one place, one out of the grid, one of no size.
        |m| m.parts[1].cell = m.parts[0].cell,
        |m| m.parts[1].cell.down = [200, 201],
        |m| m.parts[1].cell.across = [9, 200],
        |m| m.parts[1].cell.down = [3, 3],
        |m| m.parts[1].cell.across = [2, 1],
        // In a row of a few pixels it would lie over the next one.
        |m| {
            let y = usize::from(m.parts[2].cell.down[0]);
            m.rows[y] = Row::Px(2);
        },
        // In a narrow column nothing is to be read.
        |m| {
            m.columns.iter_mut().for_each(|c| {
                if let Column::UpTo(n) = c {
                    *n = 80;
                }
            })
        },
        |m| {
            m.columns.iter_mut().for_each(|c| {
                if let Column::UpTo(_) = c {
                    *c = Column::Rest(0);
                }
            })
        },
        |m| {
            m.columns.iter_mut().for_each(|c| {
                if let Column::Px(n) = c {
                    *n = 48;
                }
            })
        },
        |m| m.columns.clear(),
        |m| m.space = [200, 0],
        |m| m.rows[0] = Row::Px(200),
        |m| m.panels[0].round = [200; 4],
        |m| m.panels[0].shape = Some("none".into()),
        |m| m.panels[0].fill = Some(Ground::default()),
        |m| m.panels[0].fill = Some(Ground::new([Color::default(); MAX_GROUND_COLORS + 1], 0)),
        |m| m.panels[0].fill = Some(Ground::new([Color::default(); 2], 360)),
        |m| m.panels = vec![m.panels[0].clone(); MAX_LOOK_PANELS + 1],
        |m| {
            m.panels[0].shadow = Some(Shadow {
                blur: 40,
                ..Shadow::default()
            });
        },
        |m| {
            m.panels[0].shadow = Some(Shadow {
                part: 90,
                ..Shadow::default()
            });
        },
        // Two shadows, which one after another are as deep as nothing reads on.
        |m| {
            m.panels = vec![m.panels[0].clone(); 2];
        },
        |m| m.lines[0].pad = [90; 4],
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let look = with(bubbles(), |k| k.content == Content::Words, change);
        assert!(look.problem().is_some(), "case {i}");
    }
    let faced = |k: &Kind| !k.own && !k.direct && k.last;
    let faces: [fn(&mut Face); 5] = [
        |f| f.size = 80,
        |f| f.size = 4,
        |f| f.round = 90,
        // Over what was written, and in a column narrower than it.
        |f| f.cell.across = [0, 6],
        |f| f.cell.across = [1, 2],
    ];
    for (i, change) in faces.into_iter().enumerate() {
        let mut look = with(bubbles(), faced, |_| {});
        for k in kinds().iter().filter(|k| faced(k)) {
            let at = usize::from(look.of[k.place()]);
            change(look.messages[at].face.as_mut().unwrap());
        }
        assert!(look.problem().is_some(), "face {i}");
    }
}

/// Whoever wrote a message is seen by it in a chat of any width: the name has room, and is not under what they wrote, where
/// it would be taken for the next one's.
#[test]
fn a_name_has_its_room_before_what_was_written() {
    let named = |k: &Kind| !k.own && !k.direct && k.first;
    let name_line = |m: &mut Message| m.lines.iter().position(|l| l.items.iter().any(NAME)).unwrap();
    let cases: [fn(&mut Message, usize); 6] = [
        // In a column of nothing at the edge of the chat, or in the room of the picture.
        |m, i| {
            m.columns.push(Column::Px(0));
            let n = m.columns.len() as u8;
            m.lines[i].at = At::Cell(Cell::of([n - 1, n], [0, 9]));
        },
        |m, i| m.lines[i].at = At::Cell(Cell::of([1, 3], [0, 9])),
        // Beside what was written, which it would leave no room for.
        |m, i| {
            m.columns.insert(0, Column::UpTo(MAX_BLOCK_WIDE));
            let cells = m
                .parts
                .iter_mut()
                .map(|p| &mut p.cell)
                .chain(m.panels.iter_mut().map(|p| &mut p.cell));
            for c in cells.chain(m.face.iter_mut().map(|f| &mut f.cell)) {
                c.across = c.across.map(|n| n + 1);
            }
            m.lines[i].at = At::Cell(Cell::of([0, 1], [0, 9]));
        },
        // Under it, and at its end.
        |m, i| {
            let y = m.row(Row::Fit);
            m.lines[i].at = At::Cell(Cell::at(4, y));
        },
        |m, i| m.lines[i].at = At::Tail,
        // The time in a room of four pixels.
        |m, i| {
            let time = m.lines.iter().position(|l| l.items.iter().any(TIME)).unwrap();
            assert_ne!(i, time);
            m.columns.push(Column::Px(4));
            let n = m.columns.len() as u8;
            m.lines[time].at = At::Cell(Cell::of([n - 1, n], [0, 9]));
        },
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut look = with(bubbles(), named, |_| {});
        for k in kinds().iter().filter(|k| named(k)) {
            let m = &mut look.messages[usize::from(look.of[k.place()])];
            let line = name_line(m);
            change(m, line);
            m.face = None;
        }
        assert!(look.problem().is_some(), "case {i}");
    }
}

#[test]
fn a_look_keeps_to_its_limits() {
    let cases: [fn(&mut Look); 17] = [
        |l| l.group = 2000,
        |l| l.text.size = Some(200),
        |l| l.names = vec![Color::default(); MAX_NAME_COLORS + 1],
        |l| l.of.truncate(4),
        |l| l.of[3] = 250,
        |l| l.messages.clear(),
        |l| l.shapes[0].id = "Own".into(),
        |l| l.shapes[0].id = "their".into(),
        |l| l.shapes[0].path = "url(x)".into(),
        |l| l.shapes[0].slice = [16, 0, 16, 0],
        |l| l.albums.push(l.albums[0].clone()),
        |l| {
            l.albums[0].pictures.pop();
        },
        |l| l.albums[0].pictures[0].across = [0, 3],
        |l| l.albums[0].width = 2000,
        // Two in one place, a picture of a few pixels, all of them higher than a chat is.
        |l| l.albums[0].pictures[1] = l.albums[0].pictures[0],
        |l| {
            (l.albums[0].columns, l.albums[0].high) = (6, 25);
        },
        |l| {
            let ten = Album::flow(1, &[[1, 1]; MAX_ALBUM]);
            (l.albums[0].columns, l.albums[0].high, l.albums[0].pictures) = (1, 200, ten);
        },
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut look = bubbles();
        change(&mut look);
        assert!(look.problem().is_some(), "case {i}");
    }
    // Every colour of a shape is a picture of its own, and so is every shadow of it.
    let changes: [fn(&mut Panel, u32); 2] = [
        |p, n| p.line = Some(Color::rgb(n)),
        |p, n| p.shadow.as_mut().unwrap().color = Color::rgb(n),
    ];
    for change in changes {
        let mut look = with(bubbles(), |k| k.last && k.content != Content::Pictures, |_| {});
        let panels = look.messages.iter_mut().flat_map(|m| &mut m.panels);
        for (n, p) in panels.filter(|p| p.shape.is_some()).enumerate() {
            change(p, n as u32);
        }
        assert!(look.problem().is_some());
    }
}

#[test]
fn pictures_of_an_album_take_the_places_there_are() {
    let of = |columns, spans: &[[u8; 2]]| Album::flow(columns, spans);
    let cell = |x, y, w, h| Cell::of([x, x + w], [y, y + h]);
    assert_eq!(
        of(2, &[[2, 1], [1, 1], [1, 1]]),
        [cell(0, 0, 2, 1), cell(0, 1, 1, 1), cell(1, 1, 1, 1)]
    );
    // Beside a high one, and one wider than the grid is all of it.
    assert_eq!(
        of(2, &[[1, 2], [1, 1], [1, 1], [5, 1]]),
        [cell(0, 0, 1, 2), cell(1, 0, 1, 1), cell(1, 1, 1, 1), cell(0, 2, 2, 1)]
    );
    let a = &bubbles().albums[1];
    assert_eq!((a.pictures.len(), a.rows()), (3, 2));
    assert!((a.height() - 360.0).abs() < 1e-9);
}

/// What is not of the contract is refused as it is read: no style, address or text gets in by a field.
#[test]
fn only_what_the_contract_has_is_read() {
    let good = serde_json::to_value(bubbles()).unwrap();
    let read = |v: serde_json::Value| serde_json::from_value::<Look>(v);
    assert!(read(good.clone()).is_ok());
    let cases: [fn(&mut serde_json::Value); 7] = [
        |v| v["css"] = json!("x"),
        |v| v["messages"][0]["style"] = json!("x"),
        |v| v["messages"][0]["panels"][0]["fill"]["colors"][0] = json!("url(x)"),
        |v| v["messages"][0]["panels"][0]["fill"]["angle"] = json!("to top"),
        |v| v["messages"][0]["columns"][0] = json!({"px": 1000}),
        |v| v["messages"][0]["parts"][0]["part"] = json!("secret"),
        |v| v["names"][0] = json!("author"),
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut v = good.clone();
        change(&mut v);
        assert!(read(v).is_err(), "case {i}");
    }
}

/// A small thing lies on every panel that is under it in part or in whole.
#[test]
fn a_line_knows_what_is_under_it() {
    let look = bubbles();
    let own = Kind {
        own: true,
        ..Kind::default()
    };
    let mut m = look.draws(own).unwrap().1.clone();
    let tail = m.lines.iter().find(|l| l.at == At::Tail).cloned().unwrap();
    assert_eq!(m.under(&tail).count(), 1);
    for across in [[2, 3], [0, 1]] {
        m.panels.push(Panel {
            cell: Cell::of(across, [0, 9]),
            ..Panel::default()
        });
    }
    assert_eq!(m.under(&tail).count(), 2);
}

#[test]
fn an_ink_is_moved_till_it_reads() {
    let t = theme();
    let on = [t.surface, t.ground];
    let blue = t.ink(Color::rgb(0x2040ff), &on);
    assert!(
        on.iter().all(|g| paint::contrast(g.0, blue.0) >= paint::MIN_INK - 1e-9),
        "{blue:?}"
    );
    assert_eq!(t.ink(t.inks.link, &on), t.inks.link);
}

/// A shadow falls on the chat and on the message above: what is written there reads, also under two of them.
#[test]
fn a_shadow_is_as_deep_as_all_reads_in_it() {
    let (t, on) = (theme(), [theme().ground, theme().surface]);
    let of = |color, part| Shadow {
        down: 1,
        blur: 4,
        color: Color::rgb(color),
        part,
    };
    for color in [0, 0xffffff, 0xff0000] {
        let s = t.shade(&of(color, MAX_SHADOW_PART), &on);
        assert!(
            on.iter().all(|u| t.reads(s.over(*u)) && t.reads(s.over(s.over(*u)))),
            "{s:?}"
        );
        assert_eq!(t.shade(&s, &on), s);
    }
    assert_eq!(t.shade(&of(0, 10), &on), of(0, 10));
    assert!(t.shade(&of(0xffffff, 40), &on).part < 40);
}

/// Why the look is refused with every message so.
fn refused(of: fn(&Kind) -> bool, change: fn(&mut Message)) -> &'static str {
    with(bubbles(), of, change).problem().unwrap_or("taken")
}

/// What is measured by its columns has them: none of them is taken by another, nor by its own room.
#[test]
fn a_place_is_as_wide_as_it_is_told() {
    let words = |k: &Kind| k.content == Content::Words && k.own;
    // Columns of the rest beside one as wide as what is in it, in one place with some of them: they take all of it.
    let shared = refused(words, |m| {
        let x = m.parts[0].cell.across[0];
        m.parts.iter_mut().for_each(|p| p.cell.across = [x, x + 2]);
        m.columns = vec![Column::Px(8), Column::Px(8), Column::UpTo(320)];
        m.columns.extend([Column::Rest(0); 3]);
    });
    assert!(shared.starts_with("what was written needs"), "{shared}");
    // The room around it is not for it: 80 pixels beside it and 48 at its own sides fill the 128 there may be.
    let padded = |n: u8| {
        let mut look = bubbles();
        for m in &mut look.messages {
            for p in &mut m.parts {
                (p.pad[1], p.pad[3]) = (n, n);
            }
        }
        look.problem()
    };
    assert_eq!(padded(8), None);
    assert!(padded(24).is_some_and(|p| p.starts_with("what was written needs")));

    // The time beside what was written: "12:30" needs three of its letters, the mark by itself less.
    let beside = |wide: u8, pad: u8, checks: bool| {
        let mut look = samples::log(&theme(), &kinds());
        let m = &mut look.messages[0];
        m.columns.insert(0, Column::Px(wide));
        m.parts.iter_mut().for_each(|p| p.cell.across = [2, 3]);
        let time = m.lines[0].items.remove(0);
        m.lines[0].at = At::Lead;
        let line = |items| Line {
            items,
            at: At::Cell(Cell::of([0, 1], [0, 8])),
            pad: [0, 0, 0, pad],
            ..Line::default()
        };
        if checks {
            m.lines.push(Line {
                at: At::Tail,
                ..line(vec![time])
            });
            let unread = Item::Check {
                mark: Mark::One,
                ink: Ink::Of(theme().inks.muted),
            };
            let mut own = m.clone();
            own.lines.push(line(vec![unread]));
            look.messages.push(own);
            look.of = kinds().iter().map(|k| u8::from(k.own)).collect();
        } else {
            m.lines.push(line(vec![time]));
        }
        look.problem()
    };
    let narrow = Some("a name needs as much room as what was written, a time columns of 3 letters of it");
    assert_eq!((beside(36, 0, false), beside(48, 12, false)), (None, None));
    assert_eq!((beside(35, 0, false), beside(36, 12, false)), (narrow, narrow));
    assert_eq!((beside(14, 0, true), beside(13, 0, true)), (None, narrow));
}

/// A message with no name that goes on a group stays where the group is, also where neither is on a side.
#[test]
fn a_group_stays_in_its_place() {
    fn place(m: &mut Message, columns: [Column; 2], x: Align) {
        let text = u8::from(matches!(columns[1], Column::UpTo(_)));
        m.columns = columns.to_vec();
        m.panels.clear();
        m.face = None;
        for p in &mut m.parts {
            (p.cell.across, p.x) = ([text, text + 1], x);
        }
        for l in &mut m.lines {
            if let At::Cell(c) = &mut l.at {
                c.across = [text, text + 1];
            }
        }
    }
    let named = |m: &mut Message| {
        m.rows.insert(0, Row::Fit);
        m.parts
            .iter_mut()
            .for_each(|p| p.cell.down = p.cell.down.map(|n| n + 1));
        m.lines.retain(|l| !l.items.iter().any(NAME));
        m.lines.push(Line {
            items: vec![Item::Name { ink: Ink::Author }],
            at: At::Cell(Cell::at(m.parts[0].cell.across[0], 0)),
            ..Line::default()
        });
        m.space = [8, 8];
    };
    const LEFT: [Column; 2] = [Column::UpTo(560), Column::Rest(0)];
    const RIGHT: [Column; 2] = [Column::Rest(0), Column::UpTo(560)];
    let look = |goes_on: fn(&mut Message)| {
        let begun = with(bubbles(), |_| true, |m| place(m, LEFT, Align::Fill));
        let begun = with(begun, |k| k.first || k.bot, named);
        with(begun, |k| !k.first && !k.own && !k.bot, goes_on).problem()
    };
    assert_eq!(look(|_| {}), None);
    let moves: [fn(&mut Message); 3] = [
        |m| place(m, RIGHT, Align::Fill),
        |m| place(m, LEFT, Align::End),
        |m| m.parts.iter_mut().for_each(|p| p.pad[3] = 24),
    ];
    for (i, goes_on) in moves.into_iter().enumerate() {
        assert!(look(goes_on).is_some_and(|p| p.contains("goes on a group")), "{i}");
    }
}

/// A name and a mark are by the message they are of, not by the next one.
#[test]
fn a_line_is_by_its_own_message() {
    let named = |k: &Kind| !k.own && !k.direct && k.first;
    let torn = |of, change| refused(of, change).starts_with("a name or a mark is nearer");
    // Between the name and what was written, 24 pixels; between it and the message before, 7 of this one and 7 of that.
    assert!(torn(named, |m| m.lines[0].pad[2] = 24));
    assert!(torn(named, |m| m.parts.iter_mut().for_each(|p| p.pad[0] = 24)));
    assert!(!torn(named, |m| m.lines[0].pad[2] = 8));
    let apart = |m: &mut Message| {
        m.rows.insert(2, Row::Px(20));
        for c in m
            .parts
            .iter_mut()
            .map(|p| &mut p.cell)
            .chain(m.panels.iter_mut().map(|p| &mut p.cell))
        {
            c.down = c.down.map(|n| if n > 1 { n + 1 } else { n });
        }
    };
    assert!(torn(named, apart));
    // The mark in a line of its own at the end, off what was written or at the foot of a high place.
    let own = |k: &Kind| k.own;
    fn mark_under(m: &mut Message, px: &[Row], y: Align) {
        let from = m.rows.len() as u8;
        m.rows.extend(px);
        let to = m.rows.len() as u8;
        let x = m.parts[0].cell.across[0];
        let l = m.lines.iter_mut().find(|l| l.items.iter().any(CHECK)).unwrap();
        l.pad = [0; 4];
        (l.at, l.y) = (At::Cell(Cell::of([x, x + 1], [from, to])), y);
    }
    assert!(!torn(own, |m| mark_under(m, &[Row::Fit, Row::Px(6)], Align::Start)));
    assert!(torn(own, |m| mark_under(m, &[Row::Px(24), Row::Fit], Align::End)));
    assert!(torn(own, |m| mark_under(
        m,
        &[Row::Fit, Row::Px(24), Row::Fit],
        Align::End
    )));
    // Another line between them is by both, and the room around it is not.
    fn time_between(m: &mut Message, pad: u8) {
        mark_under(m, &[Row::Fit, Row::Fit], Align::End);
        let l = m.lines.iter_mut().find(|l| l.items.iter().any(CHECK)).unwrap();
        let time = Line {
            items: vec![l.items.remove(0)],
            y: Align::Start,
            pad: [pad, 0, pad, 0],
            ..l.clone()
        };
        let At::Cell(c) = l.at else { unreachable!() };
        l.at = At::Cell(Cell::at(c.across[0], c.down[1] - 1));
        m.lines.push(Line {
            at: At::Cell(Cell::at(c.across[0], c.down[0])),
            ..time
        });
        m.space[1] = 2;
    }
    assert!(!torn(own, |m| time_between(m, 1)));
    assert!(torn(own, |m| time_between(m, 12)));
    // What is not in a message with words is no matter where: the name is by the words.
    let words = |k: &Kind| k.content == Content::Words && !k.own && !k.direct && k.first;
    let files_below = |m: &mut Message| {
        let text = m.parts.iter().position(|p| p.part == Part::Text).unwrap();
        let (y, first) = (m.parts[text].cell.down, m.parts[0].cell.down);
        m.parts[0].cell.down = y;
        m.parts[text].cell.down = first;
        m.parts
            .iter_mut()
            .filter(|p| p.part == Part::Files)
            .for_each(|p| p.pad[0] = 24);
    };
    assert_eq!(refused(words, files_below), "taken");
}

/// The sides are told apart by where what was written is: with the room around it, and not by a picture over it, or by one
/// that the user has there too.
#[test]
fn a_side_is_measured_to_the_words() {
    let nameless = || with(bubbles(), |k| !k.bot && k.direct, unnamed);
    let theirs = |k: &Kind| k.direct && !k.own;
    let own = |k: &Kind| k.direct && k.own;
    // Refused for its sides, and for nothing else.
    let seen = |look: Look| match look.problem() {
        None => true,
        Some(p) => {
            assert!(p.starts_with("without names"), "{p}");
            false
        }
    };
    assert!(seen(nameless()));
    assert!(!seen(with(nameless(), theirs, |m| {
        m.parts.iter_mut().for_each(|p| p.pad[3] = 24)
    })));
    // In the middle of a wide place, or in one beside a column that others fill.
    assert!(!seen(with(nameless(), theirs, |m| {
        m.parts.iter_mut().for_each(|p| p.x = Align::Middle)
    })));
    assert!(!seen(with(nameless(), theirs, |m| m.columns[0] = Column::UpTo(50))));
    // The words of both 40 pixels from the left, and a picture at the left of theirs, of both, or over them.
    fn faced(m: &mut Message, across: [u8; 2]) {
        let y = m.row(Row::Fit);
        m.columns[0] = match m.columns[0] {
            Column::Px(_) => Column::Px(32),
            rest => rest,
        };
        m.face = Some(Face {
            cell: Cell::of(across, [y, y + 1]),
            size: 32,
            x: Align::Middle,
            ..Face::default()
        });
    }
    assert!(seen(with(nameless(), theirs, |m| faced(m, [0, 1]))));
    assert!(!seen(with(nameless(), theirs, |m| faced(m, [0, 5]))));
    // The user's own over the words, where it is no nearer to a side than theirs.
    let both = with(nameless(), theirs, |m| faced(m, [0, 1]));
    assert!(!seen(with(both, own, |m| faced(m, [0, 5]))));
}

/// The buttons that come with the pointer cover the top of a message: a time seen with them is not there.
#[test]
fn a_hovered_time_is_clear_of_the_buttons() {
    let of = |across: [u8; 2], down: [u8; 2], own_side: bool| {
        let mut look = Look::new(&kinds(), |_| {
            let mut m = Message::new(if own_side {
                [Column::Rest(32), Column::UpTo(560), Column::Px(48)]
            } else {
                [Column::Px(48), Column::Rest(0), Column::Px(48)]
            });
            m.space = [4, 4];
            m.stack(&Part::ALL, [1, 2], 0);
            m.row(Row::Fit);
            m.lines = vec![
                Line {
                    items: vec![Item::Name { ink: Ink::Author }],
                    at: At::Lead,
                    ..Line::default()
                },
                Line {
                    items: vec![Item::Time {
                        ink: Ink::Of(theme().inks.muted),
                        hover: true,
                    }],
                    at: At::Cell(Cell::of(across, down)),
                    ..Line::default()
                },
            ];
            m
        });
        look.names = vec![theme().inks.strong];
        look.problem()
    };
    assert_eq!((of([0, 1], [0, 1], false), of([1, 2], [8, 9], false)), (None, None));
    assert!(of([2, 3], [0, 1], false).is_some_and(|p| p.contains("clear of the buttons")));
    // On the right they come at the left.
    assert_eq!(of([2, 3], [0, 1], true), None);
    // Before the words, but taken to the right with them by what is before both.
    let mut look = Look::new(&kinds(), |_| {
        let mut m = Message::new([Column::Rest(0), Column::Px(40), Column::UpTo(400), Column::Px(24)]);
        m.stack(&Part::ALL, [2, 3], 0);
        m.lines = vec![
            Line {
                items: vec![Item::Name { ink: Ink::Author }],
                at: At::Lead,
                ..Line::default()
            },
            Line {
                items: vec![Item::Time {
                    ink: Ink::Of(theme().inks.muted),
                    hover: true,
                }],
                at: At::Cell(Cell::of([1, 2], [0, 1])),
                ..Line::default()
            },
        ];
        m
    });
    look.names = vec![theme().inks.strong];
    assert!(look.problem().is_some_and(|p| p.contains("clear of the buttons")));
    // Low enough, it is under none of them on either side.
    let lower = |by: u8| {
        let mut look = look.clone();
        look.messages.iter_mut().for_each(|m| m.space[0] = by);
        look.problem()
    };
    assert!(lower(23).is_some_and(|p| p.contains("clear of the buttons")));
    assert_eq!(lower(24), None);
}

/// An album is of pictures: no strips, none that the room between them leaves nothing of, and each to be seen in a narrow
/// chat.
#[test]
fn an_album_is_of_pictures() {
    let of = |width, columns, high, gap, pictures: &[Cell]| {
        let album = Album {
            width,
            columns,
            high,
            gap,
            pictures: pictures.to_vec(),
            round: 0,
        };
        albums_problem(&[album], 126)
    };
    let row = |n: u8| (0..n).map(|x| Cell::at(x, 0)).collect::<Vec<_>>();
    assert_eq!(of(360, 3, 100, 3, &row(3)), None);
    // Five in a row are dots in a narrow chat, and one in a column of a sixth is a strip.
    let refused = |p: Option<&str>| p.is_some_and(|p| p.starts_with("a picture of an album"));
    assert!(refused(of(480, 5, 100, 3, &row(5))));
    let strip = [Cell::of([0, 1], [0, 4]), Cell::of([1, 6], [0, 4])];
    assert!(refused(of(480, 6, 100, 0, &strip)));
    // As much room as there is beside it is taken off a narrow chat.
    let five = Album {
        width: 300,
        columns: 5,
        high: 100,
        gap: 3,
        round: 0,
        pictures: row(5),
    };
    let taken = |look: Look| {
        let look = Look {
            albums: vec![five.clone()],
            ..look
        };
        look.problem().is_none()
    };
    let wide = with(
        samples::log(&theme(), &kinds()),
        |_| true,
        |m| m.columns = vec![Column::Px(0), Column::Rest(0)],
    );
    assert!(taken(wide) && !taken(bubbles()));
    // The room between so many rows is more than there is for all of them in a narrow chat.
    let halves = [Cell::of([0, 6], [0, 12]), Cell::of([0, 6], [12, 24])];
    assert!(refused(of(480, 6, 25, 24, &halves)));
}

/// A shape lies on the chat, and a look has a few shadows.
#[test]
fn shapes_and_shadows_are_few() {
    let shaped = |k: &Kind| k.last && k.content != Content::Pictures;
    let under = refused(shaped, |m| {
        let under = Panel {
            shape: None,
            shadow: None,
            ..m.panels[0].clone()
        };
        m.panels.insert(0, under);
    });
    assert!(under.contains("not over another panel"), "{under}");
    let over = |m: &mut Message| {
        let over = Panel {
            shape: None,
            shadow: None,
            ..m.panels[0].clone()
        };
        m.panels.push(over);
    };
    assert_eq!(refused(shaped, over), "taken");
    let mut look = with(bubbles(), |k| k.content != Content::Pictures, |_| {});
    let shadows = look.messages.iter_mut().flat_map(|m| &mut m.panels);
    for (n, s) in shadows
        .filter(|p| p.shape.is_none())
        .filter_map(|p| p.shadow.as_mut())
        .enumerate()
    {
        s.color = Color::rgb(n as u32 % 9);
    }
    assert_eq!(look.problem(), Some("too many different shadows"));
}
