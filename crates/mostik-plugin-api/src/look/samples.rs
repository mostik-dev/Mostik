// Looks as plugins make them, for the tests of the contract and of the window: each includes this file.

/// Bubbles with tails: the user's own on the right, others' with their pictures; pictures in an album over their caption.
pub fn bubbles(theme: &Theme, kinds: &[Kind]) -> Look {
    // The user's own go from the colour of the theme's blocks at the top to a deeper one; both as faint as a shape is.
    let on_chat = |ground: Ground| theme.nearest_shape(&ground, &[theme.ground]);
    let own = on_chat(Ground::new([theme.accent, theme.accent.mix(theme.main, 0.3)], 180));
    let theirs = on_chat(theme.surface.into());
    let (text, muted) = (theme.inks.text, theme.inks.muted);
    let tail = |id: &str, slice, path: &str| ShapeDecl {
        id: id.into(),
        size: [48, 32],
        slice,
        path: path.into(),
        ..ShapeDecl::default()
    };
    let mut look = Look::new(kinds, |k| {
        let faced = !k.own && !k.direct;
        // The edge of the chat or the picture, the tail, the room in the bubble, what is written, and the room again.
        let (pad, tail, text) = (Column::Px(12), Column::Px(8), Column::UpTo(560));
        let (columns, x) = match (k.own, faced) {
            (true, _) => (vec![Column::Rest(40), pad, text, pad, tail], 2),
            (false, false) => (vec![tail, pad, text, pad, Column::Rest(40)], 2),
            (false, true) => (
                vec![Column::Px(32), Column::Px(8), tail, pad, text, pad, Column::Rest(40)],
                4,
            ),
        };
        let mut m = Message::new(columns);
        m.space = [if k.first { 6 } else { 1 }, 1];
        let within = [x, x + 1];
        m.row(Row::Px(6));
        if k.bot || (faced && k.first) {
            let y = m.row(Row::Fit);
            m.lines.push(Line {
                items: vec![Item::Name { ink: Ink::Author }],
                at: At::Cell(Cell::at(x, y)),
                ..Line::default()
            });
        }
        m.stack(&[Part::Marks, Part::Quote, Part::Files, Part::Voice, Part::Forwarded], within, 2);
        m.stack(&[Part::Text], within, 0);
        let mut items = vec![Item::Time {
            ink: Ink::Of(muted),
            hover: false,
        }];
        if k.own {
            let read = k.read == Some(true);
            items.push(Item::Check {
                mark: if read { Mark::Two } else { Mark::One },
                ink: Ink::Of(if read { theme.inks.link } else { muted }),
            });
        }
        m.lines.push(Line {
            items,
            at: At::Tail,
            gap: 3,
            pad: [4, 0, 0, 8],
            ..Line::default()
        });
        m.stack(&[Part::Reactions, Part::Thread], within, 4);
        let end = m.row(Row::Px(6)) + 1;
        if k.content != Content::Pictures {
            // The last of a group is a shape, its tail in a column of its own.
            let across = match (k.last, k.own) {
                (false, _) => [x - 1, x + 2],
                (true, true) => [x - 1, x + 3],
                (true, false) => [x - 2, x + 2],
            };
            m.panels.push(Panel {
                cell: Cell::of(across, [0, end]),
                fill: if k.own { &own } else { &theirs }.clone(),
                round: [14; 4],
                shape: k.last.then(|| if k.own { "own" } else { "their" }.to_owned()),
                shadow: Some(Shadow {
                    down: 1,
                    blur: 2,
                    color: Color::rgb(0),
                    part: 18,
                }),
                ..Panel::default()
            });
        }
        m.face = (faced && k.last).then(|| Face {
            cell: Cell::of([0, 1], [0, end]),
            size: 32,
            round: 50,
            y: Align::End,
            ..Face::default()
        });
        m
    });
    look.group = MAX_GROUP_MINUTES;
    look.names = vec![text.mix(Color::rgb(0xff4060), 0.6), text.mix(Color::rgb(0x40a0ff), 0.6)];
    look.shapes = vec![
        tail(
            "own",
            [14, 18, 14, 14],
            "M10.5 0.5 H30 A10 10 0 0 1 40 10.5 V22 C40 27 42.5 30 47.5 31.5 C42 32 38 30.5 35.5 28.5 C33.5 30.5 31.5 31.5 30 \
             31.5 H10.5 A10 10 0 0 1 0.5 21.5 V10.5 A10 10 0 0 1 10.5 0.5 Z",
        ),
        tail(
            "their",
            [14, 14, 14, 18],
            "M37.5 0.5 H18 A10 10 0 0 0 8 10.5 V22 C8 27 5.5 30 0.5 31.5 C6 32 10 30.5 12.5 28.5 C14.5 30.5 16.5 31.5 18 31.5 \
             H37.5 A10 10 0 0 0 47.5 21.5 V10.5 A10 10 0 0 0 37.5 0.5 Z",
        ),
    ];
    look.albums = (2..=4u8)
        .map(|n| Album {
            width: 360,
            columns: 2,
            high: 100,
            gap: 3,
            round: 6,
            // The first of an odd number is over both columns.
            pictures: Album::flow(2, &[[1 + n % 2, 1], [1, 1], [1, 1], [1, 1]][..usize::from(n)]),
        })
        .collect();
    look
}

/// A log: every message a line, `12:30 Ada: text`, in letters all as wide.
pub fn log(theme: &Theme, kinds: &[Kind]) -> Look {
    let mut look = Look::new(kinds, |_| {
        let mut m = Message::new([Column::Px(16), Column::Rest(0), Column::Px(16)]);
        m.space = [1, 1];
        m.stack(&Part::ALL, [1, 2], 0);
        m.lines.push(Line {
            items: vec![
                Item::Time {
                    ink: Ink::Of(theme.inks.muted),
                    hover: false,
                },
                Item::Name { ink: Ink::Author },
            ],
            at: At::Lead,
            gap: 6,
            pad: [0, 6, 0, 0],
            ..Line::default()
        });
        m
    });
    look.group = 0;
    look.names = vec![theme.inks.strong];
    look.text = Text {
        mono: true,
        size: Some(93),
    };
    look
}
