//! The look of the messages: the one the plugin the user turned on drew ([`mostik_plugin_api::look`]), or Mostik's own.
//! The plugin tells how each kind of message is drawn; here a row is told which of these it is ([`Row`]), and what the
//! plugin drew becomes a style sheet of the page ([`sheet`]). Mostik's own look is in the styles, and nothing of it is
//! made here.

use std::fmt::Write as _;
use std::sync::Arc;

use leptos::prelude::*;
use mostik_core::{ChatId, ChatKind, Message, Snapshot, Timestamp, UserId, receipts};

use super::asked::{self, Answer, Asked};
use super::painted::{self, Known};
use super::state::Ctx;
use crate::bridge::look::paint::{self, Color, Ground, Rgb};
use crate::bridge::look::{
    self, Album, Align, At, Cell, Column, Content, Ink, Item, Kind, Mark, Panel, Part, Repeat, Shadow, Side,
};
use crate::bridge::scene::Theme;
use crate::bridge::{self, Look};

/// Asks the plugin for its look as the user turns it on, and as they change its settings or the theme.
pub(super) fn ask_as_it_changes(c: Ctx) {
    let wanted = Memo::new(move |_| {
        c.settings.with(|s| {
            c.plugins.with(|p| {
                c.theme
                    .with(|t| Asked::new(p, s.look.as_ref(), |p| p.look, t.as_ref(), false, s.lang))
            })
        })
    });
    let ask = async |asked: Asked| {
        // Without its styles there is no look.
        if !painted::can_adopt() {
            return Err(crate::i18n::tr().p_look_unable.to_owned());
        }
        let look = bridge::plugin_look(asked.of, asked.theme, asked.lang).await?;
        // Checked by the backend too: what is no look is not drawn, wherever it came from.
        match look.problem() {
            None => Ok(Answer {
                now: Some(Arc::new(look)),
                again: None,
            }),
            Some(problem) => Err(problem.to_owned()),
        }
    };
    asked::ask_as_it_changes(c, wanted, c.look, ask, painted::paint);
    // The chats left are gone back to with rows of other heights.
    Heights::new(c).on_change(crate::ops::rows_changed);
}

/// What gives the rows of every feed their heights but the messages: whether pictures are shown in them, the look, and
/// whether there are marks in it.
#[derive(Clone, Copy)]
pub(super) struct Heights(Memo<(bool, Option<Look>, bool)>);

impl Heights {
    pub fn new(c: Ctx) -> Self {
        Self(Memo::new(move |_| {
            // Not its colours: in another theme all stays where it is.
            let look = c.look.with(|l| l.now.as_ref().map(|look| look.uncoloured()));
            let marks = look.is_some() && c.settings.with(|s| s.show_read_receipts);
            (c.inline_media.get(), look, marks)
        }))
    }

    pub fn track(self) {
        self.0.track();
    }

    /// Runs `then` as they change: the browser cuts a list that got shorter, which is no scroll of the user's.
    pub fn on_change(self, then: impl Fn() + 'static) {
        Effect::new(move |was: Option<_>| {
            let now = self.0.get();
            if was.is_some_and(|was| was != now) {
                then();
            }
            now
        });
    }
}

/// Whether chat `chat` is with one person, or with oneself. One not known is taken for a chat of several people,
/// where everyone else is named.
pub(super) fn is_direct(s: &Snapshot, chat: &ChatId) -> bool {
    s.chat(chat)
        .is_some_and(|ch| matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes))
}

/// What the messages of a chat are drawn by. A feed follows it once for all its lines and tells each how it is
/// drawn ([`Drawn`]): see `feed::FeedCtx`.
#[derive(Clone, PartialEq)]
pub(super) struct Drawing {
    chat: ChatId,
    me: UserId,
    look: Option<Arc<Look>>,
    /// See [`is_direct`].
    direct: bool,
    /// The user wants to see who has read their messages: without it there are no marks by them.
    marks: bool,
    /// What tells whether the user's messages were read (see [`receipts::is_read`]), if the look follows it.
    reads: Option<(ChatKind, Timestamp)>,
}

/// What a message is drawn by, but for what its line knows itself ([`Drawn::row`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Drawn {
    /// None for Mostik's own look.
    look: Option<Arc<Look>>,
    own: bool,
    direct: bool,
    marks: bool,
    /// Whether it has been read: `None` where Telemost does not tell, or the look does not follow it.
    pub read: Option<bool>,
}

impl Drawn {
    /// The user's own message on its way to chat `chat`.
    pub fn sending(look: Option<Arc<Look>>, direct: bool) -> Self {
        Self {
            look,
            own: true,
            direct,
            marks: false,
            read: None,
        }
    }

    /// No look of a plugin is on.
    pub fn own_look(&self) -> bool {
        self.look.is_none()
    }

    /// How it is drawn, of a bot's or not, as the first or the last of its group, with this in it. None in Mostik's own
    /// look.
    pub fn row(&self, bot: bool, first: bool, last: bool, content: Content) -> Option<Row> {
        let look = self.look.clone()?;
        let kind = Kind {
            own: self.own,
            direct: self.direct,
            // The user is nobody's bot.
            bot: bot && !self.own,
            first,
            last,
            content,
            read: self.read,
        };
        let (at, _) = look.draws(kind)?;
        Some(Row {
            look,
            at,
            marks: self.marks,
        })
    }
}

impl Drawing {
    pub fn now(c: Ctx, chat: ChatId) -> Self {
        let look = c.look.with(|l| l.now.clone());
        let marks = look.is_some() && c.settings.with(|s| s.show_read_receipts);
        let reads = marks && look.as_ref().is_some_and(|l| l.by_reads());
        c.snap.with(|s| {
            let of = s.chat(&chat);
            Self {
                me: s.me.clone(),
                look,
                direct: is_direct(s, &chat),
                marks,
                reads: of.filter(|_| reads).map(|ch| (ch.kind.clone(), ch.peer_seen_ts)),
                chat,
            }
        })
    }

    /// By `look`, in the chat of `m` with one person, who has read up to `seen`; `m` is the user's own.
    #[cfg(test)]
    pub fn sample(m: &Message, look: Option<&Look>, seen: Timestamp) -> Self {
        let kind = ChatKind::Direct {
            peer: UserId("peer".into()),
        };
        Self {
            chat: m.chat_id.clone(),
            me: m.author.clone(),
            look: look.cloned().map(Arc::new),
            direct: true,
            marks: look.is_some(),
            reads: look.is_some_and(Look::by_reads).then_some((kind, seen)),
        }
    }

    pub fn of(&self, m: &Message) -> Drawn {
        let here = m.chat_id == self.chat;
        let told = self.reads.as_ref().filter(|_| here);
        Drawn {
            look: self.look.clone(),
            own: m.author == self.me,
            direct: here && self.direct,
            marks: self.marks,
            read: told.and_then(|(kind, seen)| receipts::is_read(kind, *seen, &self.me, m)),
        }
    }
}

/// How a row is drawn by a look: which of its [`Look::messages`] it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    look: Arc<Look>,
    at: u8,
    marks: bool,
}

/// What a row is built of by a look: all but what the styles give it, so that it is not built again as the message is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Form {
    pub panels: usize,
    /// How large the picture of the author is, if there is one.
    pub face: Option<u8>,
    pub lines: Vec<(Spot, Vec<Piece>)>,
    /// How many colours the names of authors have.
    pub names: usize,
}

/// Where a line is: in a place of its own, or before or after what is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    Cell,
    Lead,
    Tail,
}

/// A thing of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// The name, in the colour of its author or in that of the line.
    Name {
        authors: bool,
    },
    /// The time, seen with the pointer over the message only or always.
    Time {
        hover: bool,
    },
    Check,
}

impl Row {
    fn message(&self) -> &look::Message {
        &self.look.messages[usize::from(self.at)]
    }

    /// What its styles go by ([`sheet`]).
    pub fn class(&self) -> String {
        // The buttons of a message at the right are on its other side.
        let end = if self.message().side() == Some(Side::End) {
            " at-end"
        } else {
            ""
        };
        format!(" laid m{}{end}", self.at)
    }

    pub fn mark(&self) -> Option<Mark> {
        self.message().mark()
    }

    pub fn form(&self) -> Form {
        let m = self.message();
        let piece = |i: &Item| match *i {
            Item::Name { ink } => Piece::Name {
                authors: ink == Ink::Author,
            },
            Item::Time { hover, .. } => Piece::Time { hover },
            Item::Check { .. } => Piece::Check,
        };
        let line = |l: &look::Line| {
            let spot = match l.at {
                At::Cell(_) => Spot::Cell,
                At::Lead => Spot::Lead,
                At::Tail => Spot::Tail,
            };
            let shown = |p: &Piece| self.marks || *p != Piece::Check;
            (spot, l.items.iter().map(piece).filter(shown).collect())
        };
        Form {
            panels: m.panels.len(),
            face: m.face.as_ref().map(|f| f.size),
            lines: m.lines.iter().map(line).collect(),
            names: self.look.names.len(),
        }
    }
}

impl Form {
    /// The lines at `spot`, their things as `piece` draws them.
    pub fn drawn(&self, spot: Spot, piece: impl Fn(Piece) -> AnyView) -> AnyView {
        let class = match spot {
            Spot::Cell => "msg-line",
            Spot::Lead => "msg-line lead",
            Spot::Tail => "msg-line tail",
        };
        let line = |(k, (_, l)): (usize, &(Spot, Vec<Piece>))| {
            view! { <div class=format!("{class} l{k}")>{l.iter().map(|p| piece(*p)).collect_view()}</div> }
        };
        let lines = self.lines.iter().enumerate();
        let lines = lines.filter(|(_, (at, l))| *at == spot && !l.is_empty());
        lines.map(line).collect_view().into_any()
    }

    pub fn named(&self) -> bool {
        self.lines
            .iter()
            .any(|(_, l)| l.iter().any(|p| matches!(p, Piece::Name { .. })))
    }
}

/// The class of the colour author `id` has of `names`: the same in every chat.
pub(super) fn author_class(id: &str, names: usize) -> String {
    // FNV-1a: the same in every run and on every machine.
    let hash = id
        .bytes()
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    match names {
        0 => String::new(),
        n => format!(" a{}", hash as usize % n),
    }
}

/// The class of the place of a part of a message.
pub(super) fn part_class(part: Part) -> &'static str {
    match part {
        Part::Marks => "at-marks",
        Part::Quote => "at-quote",
        Part::Text => "at-text",
        Part::Voice => "at-voice",
        Part::Forwarded => "at-forwarded",
        Part::Files => "at-files",
        Part::Reactions => "at-reactions",
        Part::Thread => "at-thread",
    }
}

fn area(c: Cell) -> String {
    let ([left, right], [top, bottom]) = (c.across, c.down);
    format!("grid-area:{}/{}/{}/{}", top + 1, left + 1, bottom + 1, right + 1)
}

fn aligned(a: Align) -> &'static str {
    match a {
        Align::Fill => "stretch",
        Align::Start => "start",
        Align::Middle => "center",
        Align::End => "end",
    }
}

fn pixels(of: &[u8]) -> String {
    of.iter().map(|n| format!("{n}px")).collect::<Vec<_>>().join(" ")
}

/// The columns of a message. In a narrow chat what only sets it off its other side gives way to a tenth of it.
fn columns(of: &[Column]) -> String {
    let one = |c: &Column| match *c {
        Column::Px(n) => format!("{n}px"),
        Column::UpTo(n) => format!("fit-content({n}px)"),
        Column::Rest(0) => "minmax(0,1fr)".to_owned(),
        Column::Rest(n) => format!("minmax(min({n}px,10%),1fr)"),
    };
    of.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// `look` in the colours it is drawn in: as near to the plugin's own as text reads on, or as they read themselves, in theme
/// `t` over what the backdrop has `behind`.
fn toned(look: &Look, t: &Theme, behind: &[Rgb]) -> Look {
    let mut look = look.clone();
    // One colour has no angle: a box and a shape of it have the same.
    let panels = look.messages.iter_mut().flat_map(|m| &mut m.panels);
    for g in panels.filter_map(|p| p.fill.as_mut()).filter(|g| g.colors.len() == 1) {
        g.angle = 0;
    }
    let colors = |of: Vec<Rgb>| -> Vec<Color> { of.into_iter().map(Color).collect() };
    let edges = |of: Vec<Color>| colors(paint::edges(of.iter().map(|c| c.0).collect()));
    let ends = |of: &[Color]| colors(paint::ends(of.iter().map(|c| c.0)));
    // What is under all of it.
    let chat = [t.ground].into_iter().chain(behind.iter().map(|c| Color(*c)));
    let chat = edges(chat.collect());
    let grounds = |p: &Panel| -> Vec<Ground> { p.fill.iter().cloned().chain(p.line.map(Ground::from)).collect() };
    // A shape is faint on what is under it, and so is a box of the same colour: a block is a box in the middle of a group and
    // a shape at its end. One that cannot be so is not drawn.
    let mut shapes: Known<Ground, Option<Ground>> = Known::default();
    let panels = look.messages.iter().flat_map(|m| &m.panels);
    let shaped: Vec<Ground> = panels.filter(|p| p.shape.is_some()).flat_map(grounds).collect();
    let mut boxes: Known<Ground, Ground> = Known::default();
    let mut near = |g: Ground, shape: bool| -> Option<Ground> {
        let faint = shaped
            .contains(&g)
            .then(|| shapes.get(g.clone(), |g| t.nearest_shape(g, &chat)));
        match faint.flatten() {
            None if !shape => Some(boxes.get(g, |g| t.nearest_ground(g))),
            faint => faint,
        }
    };
    for p in look.messages.iter_mut().flat_map(|m| &mut m.panels) {
        let shape = p.shape.is_some();
        p.fill = p.fill.take().and_then(|g| near(g, shape));
        p.line = p.line.and_then(|c| near(c.into(), shape)).map(|g| g.colors[0]);
    }
    let of_panel = |p: &Panel| -> Vec<Color> { p.fill.iter().flat_map(Ground::shades).chain(p.line).collect() };
    // The shadow of a message falls on the one above it too.
    let drawn = shapes.all().flatten().chain(boxes.all());
    let all = edges(drawn.flat_map(Ground::shades).chain(chat.iter().copied()).collect());
    let mut shadows: Known<Shadow, Shadow> = Known::default();
    let of_shadow = look.messages.iter_mut().flat_map(|m| &mut m.panels);
    for s in of_shadow.filter_map(|p| p.shadow.as_mut()) {
        *s = shadows.get(*s, |s| t.shade(s, &all));
    }
    // The darkest and the lightest of what is under a small thing on `of`: a shadow may make another of them so.
    let shaded = |of: Vec<Color>| -> Vec<Color> {
        let on = edges(of);
        let once = |all: &[Color]| -> Vec<Color> {
            let over = shadows.all().flat_map(|s| all.iter().map(|c| s.over(*c)));
            over.chain(all.iter().copied()).collect()
        };
        ends(&once(&once(&on)))
    };
    // Under the pointer the chat has the colour of its blocks.
    let on_chat = shaded([chat, vec![t.surface]].concat());
    let mut on_panels = Known::default();
    let mut on_panel = |p: &Panel| on_panels.get((p.fill.clone(), p.line), |_| shaded(of_panel(p)));
    // What the names in the colours of their authors lie on, all of them: an author has one colour everywhere.
    let mut named_on: Vec<Color> = Vec::new();
    for m in &mut look.messages {
        let on: Vec<Vec<Color>> = m
            .lines
            .iter()
            .map(|l| ends(&[m.under(l).flat_map(&mut on_panel).collect(), on_chat.clone()].concat()))
            .collect();
        for (l, on) in m.lines.iter_mut().zip(on) {
            for i in &mut l.items {
                let (Item::Name { ink } | Item::Time { ink, .. } | Item::Check { ink, .. }) = i;
                match ink {
                    Ink::Of(c) => *c = t.ink(*c, &on),
                    Ink::Author => named_on.extend(&on),
                }
            }
        }
    }
    let named_on = ends(&named_on);
    for c in &mut look.names {
        *c = t.ink(*c, &named_on);
    }
    look
}

/// The styles of `look` in theme `t`, over what the backdrop has `behind`. All of it is written here, of numbers and of
/// colours.
pub(super) fn sheet(look: &Look, t: &Theme, behind: &[Rgb]) -> String {
    let look = &toned(look, t, behind);
    let mut css = String::new();
    let mut pictures = Pictures::default();
    for (i, m) in look.messages.iter().enumerate() {
        let at = format!(".laid.m{i}");
        let rows = m.rows.iter().map(|r| match r {
            look::Row::Px(n) => format!("{n}px"),
            look::Row::Fit => "auto".to_owned(),
        });
        let _ = write!(
            css,
            "{at}{{padding:{}px 0 {}px;grid-template:{} / {}}}",
            m.space[0],
            m.space[1],
            rows.collect::<Vec<_>>().join(" "),
            columns(&m.columns),
        );
        for (k, p) in m.panels.iter().enumerate() {
            let _ = write!(css, "{at} .p{k}{{{}}}", area(p.cell));
            panel(&mut css, &format!("{at} .p{k}"), p, look, &mut pictures);
        }
        if let Some(f) = &m.face {
            let _ = write!(
                css,
                "{at} .msg-gutter{{display:block;{};justify-self:{};align-self:{}}}\
                 {at} .msg-gutter .unknown{{width:{size}px;height:{size}px}}\
                 {at} .msg-gutter :is(.avatar,.avatar-img){{border-radius:{}%!important}}",
                area(f.cell),
                aligned(f.x),
                aligned(f.y),
                f.round,
                size = f.size,
            );
        }
        for (k, l) in m.lines.iter().enumerate() {
            let _ = write!(css, "{at} .l{k}{{gap:0 {}px;", l.gap);
            let _ = match l.at {
                At::Cell(cell) => write!(
                    css,
                    "{};padding:{};justify-self:{};align-self:{}}}",
                    area(cell),
                    pixels(&l.pad),
                    aligned(l.x),
                    aligned(l.y)
                ),
                At::Lead | At::Tail => write!(css, "margin:{}}}", pixels(&l.pad)),
            };
            if let Some(n) = l.size {
                let _ = write!(
                    css,
                    "{at} .l{k} :is(.msg-author,.msg-time,.out-status){{font-size:{n}px}}"
                );
            }
            for item in &l.items {
                let (class, ink) = match item {
                    Item::Name { ink } => ("msg-author", ink),
                    Item::Time { ink, .. } => ("msg-time", ink),
                    Item::Check { ink, .. } => ("msg-tick", ink),
                };
                if let Ink::Of(c) = ink {
                    let _ = write!(css, "{at} .l{k} .{class}{{color:{}}}", paint::hex(c.0));
                }
            }
        }
        for p in &m.parts {
            let _ = write!(
                css,
                "{at} .{}{{{};padding:{};justify-self:{}}}",
                part_class(p.part),
                area(p.cell),
                pixels(&p.pad),
                aligned(p.x)
            );
        }
    }
    for (n, c) in look.names.iter().enumerate() {
        let _ = write!(css, ".laid .a{n}{{color:{}}}", paint::hex(c.0));
    }
    if look.text.mono {
        css.push_str(".laid :is(.msg-text,.msg-line){font-family:var(--mono)}");
    }
    if let Some(n) = look.text.size {
        let _ = write!(css, ".laid .msg-text{{font-size:{n}%}}");
    }
    for a in &look.albums {
        album(&mut css, a);
    }
    pictures.css + &css
}

/// The pictures of the shapes of panels, each made once.
#[derive(Default)]
struct Pictures {
    of: Vec<String>,
    css: String,
}

impl Pictures {
    /// The variable with the picture `svg`.
    fn var(&mut self, svg: String) -> String {
        let at = self.of.iter().position(|o| *o == svg);
        let n = at.unwrap_or(self.of.len());
        if at.is_none() {
            let _ = write!(self.css, ":root{{--look-g{n}:url(\"{}\")}}", paint::data_uri(&svg));
            self.of.push(svg);
        }
        format!("var(--look-g{n})")
    }
}

/// How panel `p` of `look`, the elements `at`, is drawn, but where it is.
fn panel(css: &mut String, at: &str, p: &Panel, look: &Look, pictures: &mut Pictures) {
    let line = p.line;
    // One colour is a colour, several are a picture.
    let (flat, blend) = match &p.fill {
        Some(g) if g.colors.len() > 1 => (None, Some(painted::gradient(g))),
        g => (g.as_ref().and_then(|g| g.colors.first().copied()), None),
    };
    let shadow = p.shadow.filter(|s| s.part > 0);
    let shape = p.shape.as_ref().and_then(|id| look.shapes.iter().find(|s| s.id == *id));
    let Some(shape) = shape else {
        let _ = write!(css, "{at}{{border-radius:{}", pixels(&p.round));
        if let Some(c) = flat {
            let _ = write!(css, ";background:{}", paint::hex(c.0));
        }
        if let Some(blend) = blend {
            let _ = write!(css, ";background:{blend}");
        }
        // The line is no border: that would make the message higher as it comes.
        let line = line.map(|c| format!("inset 0 0 0 1px {}", paint::hex(c.0)));
        let shadow = shadow.map(|s| {
            let [r, g, b] = s.color.0;
            format!("0 {}px {}px rgb({r} {g} {b}/{}%)", s.down, s.blur, s.part)
        });
        let around: Vec<String> = line.into_iter().chain(shadow).collect();
        if !around.is_empty() {
            let _ = write!(css, ";box-shadow:{}", around.join(","));
        }
        css.push('}');
        return;
    };
    let (filled, size) = (flat.is_some() || blend.is_some(), shape.size);
    let Ok(outline) = paint::Outline::parse(&shape.path, size) else {
        return;
    };
    if !filled && line.is_none() {
        return;
    }
    let repeat = match shape.repeat {
        Repeat::Stretch => "stretch",
        Repeat::Round => "round",
        Repeat::Repeat => "repeat",
    };
    // How a picture larger than the shape by `far` on each side is cut in nine and drawn.
    let cut = |far: u16| {
        let [top, right, bottom, left] = shape.slice.map(|n| n + far);
        format!("{top} {right} {bottom} {left} fill/{top}px {right}px {bottom}px {left}px/{far}px {repeat}")
    };
    let mut over = |part: &str, how: String| {
        let _ = write!(css, "{at}{part}{{content:\"\";position:absolute;inset:-1px;{how}}}");
    };
    // The shadow is a picture under the shape: a filter is worked out anew for each message as they are scrolled.
    let framed = |picture: &str, far| format!("border:1px solid transparent;border-image:{picture} {}", cut(far));
    let [fill, line] = [flat, line].map(|c| c.map(|c| c.0));
    if let Some(blend) = blend {
        // Cut in nine it would go from colour to colour in jumps: it is over all of the panel, and the shape is cut out.
        let whole = pictures.var(outline.svg(size, Some([0; 3]), None));
        over(
            "::before",
            format!("background:{blend};-webkit-mask-box-image:{whole} {}", cut(0)),
        );
        if line.is_some() {
            over("::after", framed(&pictures.var(outline.svg(size, None, line)), 0));
        }
    } else {
        over("::before", framed(&pictures.var(outline.svg(size, fill, line)), 0));
    }
    let shadow = shadow.map(|s| framed(&pictures.var(outline.shadow(size, filled, &s)), s.reach()));
    let _ = write!(
        css,
        "{at}{{{}}}",
        shadow.as_deref().unwrap_or("border:1px solid transparent")
    );
}

/// How so many pictures stand: the whole keeps its form in a chat too narrow for it.
fn album(css: &mut String, a: &Album) {
    let n = a.pictures.len();
    let _ = write!(
        css,
        ".laid .images.n{n}{{display:grid;width:{w}px;max-width:100%;aspect-ratio:{w}/{:.1};gap:{}px;\
         grid-template:repeat({},minmax(0,1fr))/repeat({},minmax(0,1fr))}}\
         .laid .images.n{n}>.image{{width:auto!important;height:auto!important;border-radius:{}px}}",
        a.height(),
        a.gap,
        a.rows(),
        a.columns,
        a.round,
        w = a.width,
    );
    for (k, cell) in a.pictures.iter().enumerate() {
        let _ = write!(css, ".laid .images.n{n}>:nth-child({}){{{}}}", k + 1, area(*cell));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::bridge::scene::Inks;

    /// Looks as plugins make them.
    mod samples {
        use mostik_ipc::plugins::limits::MAX_GROUP_MINUTES;

        use crate::bridge::look::paint::{Color, Ground};
        use crate::bridge::look::*;
        use crate::bridge::scene::Theme;

        include!("../../../../crates/mostik-plugin-api/src/look/samples.rs");
    }

    /// The bubbles, as their plugin draws them in this theme.
    pub fn bubbled(theme: &Theme) -> Look {
        samples::bubbles(theme, &Kind::all().collect::<Vec<_>>())
    }

    fn logged(theme: &Theme) -> Look {
        samples::log(theme, &Kind::all().collect::<Vec<_>>())
    }

    pub fn theme(dark: bool) -> Theme {
        let of = |v: ([u32; 6], [u32; 6])| {
            let ([ground, surface, accent, main, side, border], inks) = v;
            let [ground, surface, accent, main, side, border] =
                [ground, surface, accent, main, side, border].map(Color::rgb);
            Theme {
                dark,
                ground,
                surface,
                accent,
                main,
                side,
                border,
                inks: Inks::of(inks.map(Color::rgb)),
            }
        };
        if dark {
            of((
                [0x1b1f27, 0x2a2f39, 0x1f2e49, 0x1164a3, 0x1d1f23, 0x333a48],
                [0xd5dae3, 0xeff2f7, 0x95a1b5, 0x82b5ee, 0xe8b38a, 0xe8678a],
            ))
        } else {
            of((
                [0xffffff, 0xf0f0f0, 0xd7e5ef, 0x1164a3, 0x1d1f23, 0xdddddd],
                [0x1d1c1d, 0x1d1c1d, 0x616061, 0x1264a3, 0xc01343, 0xa8123f],
            ))
        }
    }

    /// Who has read a message is told of the user's own ones that Telemost tells it of, where the look follows it.
    #[test]
    fn a_line_follows_the_reads_of_the_users_messages() {
        let m = Message {
            ts: 10,
            reads: None,
            ..mostik_core::mock::demo(0).messages.remove(0)
        };
        let look = bubbled(&theme(true));
        let read = |seen, m: &Message| Drawing::sample(m, Some(&look), seen).of(m).read;
        assert_eq!((read(9, &m), read(10, &m)), (Some(false), Some(true)));
        let mark = |seen| {
            let d = Drawing::sample(&m, Some(&look), seen).of(&m);
            d.row(false, true, true, Content::Words).and_then(|r| r.mark())
        };
        assert_eq!((mark(9), mark(10)), (Some(Mark::One), Some(Mark::Two)));
        // Not in Mostik's own look, nor with the receipts off.
        assert_eq!(Drawing::sample(&m, None, 10).of(&m).read, None);
        let off = Drawing {
            marks: false,
            reads: None,
            ..Drawing::sample(&m, Some(&look), 10)
        };
        assert_eq!(off.of(&m).read, None);
        let pieces = |d: &Drawing| {
            let row = d.of(&m).row(false, true, true, Content::Words).unwrap();
            row.form().lines.iter().map(|(_, l)| l.len()).sum::<usize>()
        };
        assert_eq!((pieces(&off), pieces(&Drawing::sample(&m, Some(&look), 10))), (1, 2));
        // Another chat's, and somebody else's.
        let elsewhere = Message {
            chat_id: ChatId("else".into()),
            ..m.clone()
        };
        let theirs = Message {
            author: UserId("u1".into()),
            ..m.clone()
        };
        let drawing = Drawing::sample(&m, Some(&look), 10);
        assert_eq!((drawing.of(&elsewhere).read, drawing.of(&theirs).read), (None, None));
    }

    /// A message of another chat (a pin, say) is not taken for one of a chat with one person: its author is named.
    #[test]
    fn a_line_is_told_whose_it_is() {
        let m = mostik_core::mock::demo(0).messages.remove(0);
        let look = bubbled(&theme(true));
        let drawn = |own: bool, here: bool| {
            let mut m = m.clone();
            let drawing = Drawing::sample(&m, Some(&look), 0);
            if !own {
                m.author = UserId("other".into());
            }
            if !here {
                m.chat_id = ChatId("else".into());
            }
            let d = drawing.of(&m);
            let named = |bot| d.row(bot, true, true, Content::Words).is_some_and(|r| r.form().named());
            (d.own, d.direct, named(false), named(true))
        };
        // A bot is named everywhere; the user is none.
        assert_eq!(drawn(true, true), (true, true, false, false));
        assert_eq!(drawn(false, true), (false, true, false, true));
        assert_eq!(drawn(false, false), (false, false, true, true));
    }

    /// A row is told what it is by the look, and is not built again as its message is read: that changes its class alone.
    #[test]
    fn a_row_is_built_by_its_look() {
        let look = Arc::new(bubbled(&theme(true)));
        let drawn = |own, read| Drawn {
            look: Some(look.clone()),
            own,
            direct: false,
            marks: true,
            read,
        };
        let row = |own, read, first| drawn(own, read).row(false, first, true, Content::Words).unwrap();
        let (sent, read) = (row(true, Some(false), true), row(true, Some(true), true));
        assert!(sent.class() != read.class() && sent.class().ends_with(" at-end"));
        assert_eq!(sent.form(), read.form());
        assert_eq!(
            sent.form(),
            Form {
                panels: 1,
                face: None,
                lines: vec![(Spot::Tail, vec![Piece::Time { hover: false }, Piece::Check])],
                names: 2,
            }
        );
        let theirs = row(false, None, true);
        assert!(!theirs.class().contains("at-end") && theirs.form().face == Some(32) && theirs.mark().is_none());
        assert_eq!(
            theirs.form().lines[0],
            (Spot::Cell, vec![Piece::Name { authors: true }])
        );
        assert!(!row(false, None, false).form().named());
        // Mostik's own is in the styles.
        assert_eq!(Drawn::sending(None, true).row(false, true, true, Content::Words), None);
        // An author has one colour, one of a few.
        assert_eq!(author_class("u1", 8), author_class("u1", 8));
        let all: BTreeSet<_> = (0..64).map(|n| author_class(&format!("user-{n}"), 8)).collect();
        assert!(all.len() >= 7, "{all:?}");
        assert_eq!(author_class("u1", 0), "");
    }

    /// The colour a rule of the styles gives.
    fn colour(css: &str, rule: &str, of: &str) -> Vec<Rgb> {
        let rules = css.split('}').filter(|r| r.contains(rule));
        let values = rules.filter_map(|r| r.split(['{', ';']).find_map(|d| d.strip_prefix(of)));
        values
            .map(|v| paint::parse_hex(v).unwrap_or_else(|| panic!("{v}")))
            .collect()
    }

    /// Whatever colours a plugin gives, text reads on the grounds and its small things read on theirs, over a backdrop
    /// too; and all of the styles is of Mostik's own words.
    #[test]
    fn a_look_is_painted_in_colours_text_reads_on() {
        for dark in [false, true] {
            let t = theme(dark);
            for loud in [
                None,
                Some((0xff0000, 0x00ff00)),
                Some((0xffffff, 0x000000)),
                Some((0x000000, 0xffffff)),
            ] {
                let mut look = bubbled(&t);
                if let Some((fill, ink)) = loud.map(|(f, i)| (Color::rgb(f), Color::rgb(i))) {
                    for m in &mut look.messages {
                        // The one at the end of a group goes from the colour to its opposite.
                        let blend = Ground::new([fill, ink], 90);
                        for p in &mut m.panels {
                            p.fill = Some(if p.shape.is_some() { blend.clone() } else { fill.into() });
                            // A shadow of a colour makes the lightest of what was in the middle.
                            if let Some(s) = &mut p.shadow {
                                (s.color, s.part) = (Color::rgb(0xff0000), 40);
                            }
                        }
                        for i in m.lines.iter_mut().flat_map(|l| &mut l.items) {
                            match i {
                                Item::Time { ink: of, .. } | Item::Check { ink: of, .. } => *of = Ink::Of(ink),
                                Item::Name { .. } => {}
                            }
                        }
                    }
                    look.names = vec![ink];
                }
                assert_eq!(look.problem(), None);
                let behind = [t.ground.0, t.nearest(Color::rgb(0x8090b0)).0];
                let css = sheet(&look, &t, &behind);
                let look = toned(&look, &t, &behind);
                let panels = || look.messages.iter().flat_map(|m| &m.panels);
                let grounds: Vec<Rgb> = panels()
                    .filter_map(|p| p.fill.as_ref())
                    .flat_map(Ground::shades)
                    .map(|c| c.0)
                    .collect();
                // A shape is too faint on the chat to be a mark, and a shadow leaves all to be read.
                let chat: Vec<Rgb> = behind.iter().copied().chain([t.ground.0]).collect();
                let shapes = panels().filter(|p| p.shape.is_some()).filter_map(|p| p.fill.as_ref());
                let far = |c: Color| chat.iter().map(|u| paint::contrast(c.0, *u)).fold(0.0, f64::max);
                assert!(
                    shapes
                        .flat_map(Ground::shades)
                        .all(|c| far(c) <= paint::MAX_TEXTURE + 1e-9)
                );
                let shadow = panels().find_map(|p| p.shadow).unwrap();
                let shaded = |c: &Rgb| [Color(*c), shadow.over(Color(*c)), shadow.over(shadow.over(Color(*c)))];
                assert!(grounds.iter().chain(&chat).flat_map(shaded).all(|c| t.reads(c)));
                // They are what is drawn.
                let drawn = css
                    .split('}')
                    .filter(|r| r.contains(" .p0"))
                    .filter_map(|r| r.split_once("background:"));
                let drawn: Vec<Rgb> = drawn
                    .flat_map(|(_, v)| v.split(['(', ',', ')', ' ', ';']))
                    .filter_map(paint::parse_hex)
                    .collect();
                assert!(
                    !drawn.is_empty() && drawn.iter().all(|c| grounds.contains(c)),
                    "{drawn:?}"
                );
                assert!(grounds.iter().all(|c| t.reads(Color(*c))), "{grounds:?}");
                let reads = |ink: &Rgb, on: &[Rgb]| {
                    let least = |g: &Rgb| paint::MIN_INK.min(paint::contrast(t.inks.strong.0, *g)) - 1e-9;
                    on.iter().all(|g| paint::contrast(*ink, *g) >= least(g))
                };
                // On all that is under its line, in a shadow too; a name on all there is.
                for m in &look.messages {
                    for l in &m.lines {
                        let panels = m.under(l).filter_map(|p| p.fill.as_ref()).flat_map(Ground::shades);
                        let on = panels.map(|c| c.0).chain(chat.iter().copied()).chain([t.surface.0]);
                        let on: Vec<Rgb> = on.flat_map(|c| shaded(&c)).map(|c| c.0).collect();
                        for i in &l.items {
                            if let Item::Time { ink: Ink::Of(c), .. } | Item::Check { ink: Ink::Of(c), .. } = i {
                                assert!(reads(&c.0, &on), "{dark} {loud:?} {c:?}");
                            }
                        }
                    }
                }
                let inks = |rule| colour(&css, rule, "color:");
                assert!(!inks(".msg-time{").is_empty() && !inks(".msg-tick{").is_empty());
                let names = inks(".laid .a0{");
                let everywhere: Vec<Rgb> = grounds.iter().chain(&chat).flat_map(shaded).map(|c| c.0).collect();
                assert!(names.len() == 1 && reads(&names[0], &everywhere));
                assert!(!css.contains(['<', '\\', '@']), "{css}");
                assert_eq!(css.matches('{').count(), css.matches('}').count());
                // The pictures of the shapes are Mostik's own, one for each in its colours.
                assert_eq!(
                    css.matches("url(").count(),
                    css.matches("url(\"data:image/svg+xml;base64,").count()
                );
            }
        }
    }

    /// The lightest under a shadow of a colour may be neither the lightest nor the darkest without it.
    #[test]
    fn a_time_reads_in_a_shadow_of_a_colour() {
        let t = theme(true);
        let mut look = bubbled(&t);
        for p in look.messages.iter_mut().flat_map(|m| &mut m.panels) {
            (p.shape, p.fill) = (None, Some(t.ground.into()));
            p.shadow = p.shadow.map(|s| Shadow {
                color: Color::rgb(0xff0000),
                part: 30,
                ..s
            });
        }
        // The red is lighter than the ground of the theme and darker than the blue; under a red shadow it is the lightest.
        let behind = [[0x4c, 0, 0], [0, 0, 0x90]];
        assert!(behind.iter().all(|c| t.reads(Color(*c))));
        let look = toned(&look, &t, &behind);
        let shadow = look
            .messages
            .iter()
            .flat_map(|m| &m.panels)
            .find_map(|p| p.shadow)
            .unwrap();
        assert!(shadow.part > 0);
        for c in behind.map(Color) {
            assert!(
                t.reads(shadow.over(c)) && t.reads(shadow.over(shadow.over(c))),
                "{shadow:?} {c:?}"
            );
        }
    }

    /// A box and a shape of one colour are drawn in one, over any backdrop; where a shape can be faint on none, it is not
    /// drawn, and the box is.
    #[test]
    fn a_shape_is_of_the_colour_of_its_box() {
        let t = theme(true);
        let look = bubbled(&t);
        let own = |look: &Look, last| {
            let k = Kind {
                own: true,
                last,
                ..Kind::default()
            };
            look.draws(k).unwrap().1.panels[0].fill.clone()
        };
        for behind in [t.ground, Color::rgb(0x0b0f1b), Color::rgb(0x2c3a52)] {
            let drawn = toned(&look, &t, &[behind.0]);
            assert!(
                own(&drawn, true).is_some() && own(&drawn, true) == own(&drawn, false),
                "{behind:?}"
            );
        }
        let far = toned(&look, &t, &[[0; 3], [0x50, 0x58, 0x68]]);
        assert!(own(&far, true).is_none() && own(&far, false).is_some());
    }

    /// The grid of a message, and what is in it, become styles by their numbers.
    #[test]
    fn a_look_becomes_styles() {
        let t = theme(true);
        let look = bubbled(&t);
        let css = sheet(&look, &t, &[]);
        let has = |what: &str| assert!(css.contains(what), "{what}\n{css}");
        has("fit-content(560px)");
        has("minmax(min(40px,10%),1fr)");
        has("32px 8px 8px 12px fit-content(560px) 12px minmax(min(40px,10%),1fr)}");
        has("justify-self:stretch;align-self:end}");
        has("border-radius:50%!important}");
        has(") 14 14 14 18 fill/14px 14px 14px 18px/0px stretch}");
        // Its shadow is a picture under it, larger by as far as it is seen.
        has(") 17 17 17 21 fill/17px 17px 17px 21px/3px stretch}");
        // Of several colours: over all of the panel, and a shape is cut out of it.
        has(";background:linear-gradient(180deg, #");
        has("::before{content:\"\";position:absolute;inset:-1px;background:linear-gradient(180deg, #");
        has(";-webkit-mask-box-image:var(--look-g2) 14 18 14 14 fill/14px 18px 14px 14px/0px stretch}");
        has(".laid .images.n3>:nth-child(1){grid-area:1/1/2/3}");
        has(".laid .images.n3>:nth-child(2){grid-area:2/1/3/2}");
        // Every message drawn has its rule and every part its place.
        for i in 0..look.messages.len() {
            has(&format!(".laid.m{i}{{padding:"));
            for part in Part::ALL {
                has(&format!(".laid.m{i} .{}{{grid-area:", part_class(part)));
            }
        }
        let log = sheet(&logged(&t), &t, &[]);
        assert!(
            log.contains("font-family:var(--mono)") && log.contains("font-size:93%"),
            "{log}"
        );
        assert!(!log.contains(".p0") && !log.contains(".msg-gutter"), "{log}");
        // The same in another theme but for the colours: the rows keep their heights.
        let bare = |css: &str| {
            css.split('#')
                .map(|p| p.get(6..).unwrap_or(p).to_owned())
                .collect::<String>()
        };
        let light = theme(false);
        let lit = sheet(&logged(&light), &light, &[]);
        assert!(lit != log && bare(&lit) == bare(&log));
    }

    #[test]
    fn an_album_is_laid_out() {
        let mut css = String::new();
        let album3 = Album {
            width: 363,
            columns: 2,
            high: 100,
            gap: 3,
            round: 6,
            pictures: Album::flow(2, &[[2, 1], [1, 1], [1, 1]]),
        };
        album(&mut css, &album3);
        assert!(
            css.contains("aspect-ratio:363/363.0;gap:3px;grid-template:repeat(2,minmax(0,1fr))/repeat(2,"),
            "{css}"
        );
    }
}
