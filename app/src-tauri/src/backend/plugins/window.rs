//! The windows of the system the plugins ask the user in: two answers, the first one gives nothing, and
//! neither does closing the window. On Linux Mostik draws the window itself with GTK, in the colours of
//! its page: the plugin's picture and name at the top, warnings that stand out, and what goes together (a
//! plugin's permissions, its commands, its details) folded under a title with a short summary beside it.
//! Elsewhere the system's own dialog shows the same as text. Either way it is a window of the system: the
//! page cannot answer it.

use tauri::{AppHandle, Manager};

/// A part of what a window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// A line of text.
    Line(String),
    /// A warning: it stands out, and never folds.
    Warn(String),
    /// A line of small print: an ID, a hash.
    Small(String),
    /// An empty line between paragraphs.
    Gap,
    /// Lines under `title` that fold, with `summary` beside it while they are folded; open at first
    /// when `open`.
    Fold {
        title: String,
        summary: String,
        lines: Vec<String>,
        open: bool,
    },
}

impl Part {
    /// `text` as parts: its lines, those that begin with ⚠ as warnings, empty ones as gaps.
    pub(super) fn of_text(text: &str) -> Vec<Part> {
        text.split('\n')
            .map(|line| match line {
                "" => Part::Gap,
                line if line.starts_with('⚠') => Part::Warn(line.to_owned()),
                line => Part::Line(line.to_owned()),
            })
            .collect()
    }
}

/// `parts` as the text of a window that shows only text: a fold is its title and its lines.
#[cfg(any(test, not(target_os = "linux")))]
pub(super) fn plain(parts: &[Part]) -> String {
    let mut out = vec![];
    for part in parts {
        match part {
            Part::Line(s) | Part::Warn(s) | Part::Small(s) => out.push(s.clone()),
            Part::Gap => out.push(String::new()),
            Part::Fold { title, lines, .. } => {
                out.push(format!("{title}:"));
                out.extend(lines.iter().cloned());
            }
        }
    }
    out.join("\n")
}

/// What a window asks: its question, the plugin it is about (its name and version, and its picture as a
/// PNG file Mostik drew anew), what it shows, and its two answers, the one that gives nothing first.
pub(super) struct Ask {
    pub(super) title: String,
    pub(super) about: Option<(String, Option<Vec<u8>>)>,
    pub(super) parts: Vec<Part>,
    pub(super) first: String,
    pub(super) second: String,
}

impl Ask {
    /// Its texts as a window of the system takes them (see [`dialog_text`]).
    fn cleaned(self) -> Self {
        let clean = |s: String| dialog_text(&s);
        Self {
            title: clean(self.title),
            about: self.about.map(|(name, icon)| (clean(name), icon)),
            parts: self
                .parts
                .into_iter()
                .map(|part| match part {
                    Part::Line(s) => Part::Line(clean(s)),
                    Part::Warn(s) => Part::Warn(clean(s)),
                    Part::Small(s) => Part::Small(clean(s)),
                    Part::Gap => Part::Gap,
                    Part::Fold {
                        title,
                        summary,
                        lines,
                        open,
                    } => Part::Fold {
                        title: clean(title),
                        summary: clean(summary),
                        lines: lines.into_iter().map(clean).collect(),
                        open,
                    },
                })
                .collect(),
            first: clean(self.first),
            second: clean(self.second),
        }
    }
}

/// Asks the user in a window of the system, over the main window: `true` only for `ok`. The answer
/// that gives nothing, `keep`, is first, where Enter and the default button are: the page asks for the
/// window when it likes, and a key the user meant for the message field must not approve. Closing the
/// window gives nothing either.
pub(super) async fn confirm(app: &AppHandle, title: String, message: String, keep: String, ok: String) -> bool {
    choose(app, title, message, keep, ok).await == Choice::Second
}

/// What the user picked in a window of [`choose`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    First,
    Second,
    /// The window was closed.
    Cancel,
}

/// `text` as a window of the system takes it: a NUL ends the text short in every system's dialog, and
/// makes GTK's panic. No text of the plugins has one, this is in case.
fn dialog_text(text: &str) -> String {
    text.replace('\0', "")
}

/// Asks the user in a window of the system with two answers.
pub(super) async fn choose(app: &AppHandle, title: String, message: String, first: String, second: String) -> Choice {
    let parts = Part::of_text(&message);
    ask(
        app,
        Ask {
            title,
            about: None,
            parts,
            first,
            second,
        },
    )
    .await
}

/// Asks the user `ask` in a window of the system (see [`confirm`]).
pub(super) async fn ask(app: &AppHandle, ask: Ask) -> Choice {
    let ask = ask.cleaned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || show(&handle, ask, tx));
    if shown.is_err() {
        return Choice::Cancel;
    }
    rx.await.unwrap_or(Choice::Cancel)
}

type Answer = tokio::sync::oneshot::Sender<Choice>;

/// How wide a line may be, in characters: the window is as wide as its widest line.
#[cfg(target_os = "linux")]
const CHARS: i32 = 46;
/// How high what the window shows may grow before it scrolls, in pixels: at most this, and on a small screen
/// what is left of it past the rest of the window ([`AROUND`]), so that its answers are always on the screen.
#[cfg(target_os = "linux")]
const MAX_HEIGHT: i32 = 520;
#[cfg(target_os = "linux")]
const MIN_HEIGHT: i32 = 120;
/// The window but what scrolls: its top, its answers, its margins and the frame the system draws.
#[cfg(target_os = "linux")]
const AROUND: i32 = 280;
/// The side of the plugin's picture at the top.
#[cfg(target_os = "linux")]
const ICON: i32 = 44;
/// The window's margin at its sides; the answers' row in [`CSS`] has the same.
#[cfg(target_os = "linux")]
const MARGIN: i32 = 24;
/// At least this between what scrolls and its scroll bar.
#[cfg(target_os = "linux")]
const BAR_GAP: i32 = 8;

/// The window's look: the colours of the page (`base.css`), only for the windows of [`show`].
#[cfg(target_os = "linux")]
const CSS: &str = r#"
#mostik-ask, #mostik-ask .dialog-vbox, #mostik-ask .dialog-action-area { background-color: #1a1d21; }
#mostik-ask label { color: #d1d2d3; font-size: 14px; }
#mostik-ask label.title { color: #f8f8f8; font-size: 18px; font-weight: 800; }
#mostik-ask label.sub { color: #9a9b9e; font-size: 13px; }
#mostik-ask label.small { color: #9a9b9e; font-size: 12px; }
#mostik-ask .icon { background-color: rgba(255, 255, 255, 0.06); border-radius: 10px; }
#mostik-ask .warn { background-color: rgba(232, 145, 45, 0.10); border: 1px solid rgba(232, 145, 45, 0.35); border-radius: 8px; }
#mostik-ask .warn label { color: #f2c591; }
#mostik-ask .fold { background-color: rgba(255, 255, 255, 0.04); border: 1px solid rgba(255, 255, 255, 0.08); border-radius: 8px; }
#mostik-ask .fold:hover { background-color: rgba(255, 255, 255, 0.06); }
#mostik-ask label.fold-title { color: #f8f8f8; font-weight: 700; }
#mostik-ask label.fold-summary { color: #9a9b9e; font-size: 13px; }
#mostik-ask expander arrow { color: #9a9b9e; min-width: 16px; min-height: 16px; }
#mostik-ask expander title:focus { outline: none; }
#mostik-ask expander:focus-within > title > arrow, #mostik-ask expander title:hover > arrow { color: #f8f8f8; }
#mostik-ask scrolledwindow, #mostik-ask viewport { background-color: transparent; border: none; }
#mostik-ask .dialog-action-box { margin: 4px 24px 20px; padding-top: 14px; border-top: 1px solid rgba(255, 255, 255, 0.08); }
#mostik-ask button {
  background-image: none; background-color: #25272b; color: #f8f8f8; border: 1px solid #37393d;
  border-radius: 8px; padding: 6px 18px; box-shadow: none; text-shadow: none; -gtk-icon-shadow: none;
}
#mostik-ask button label { color: inherit; font-weight: 700; }
#mostik-ask button:hover { background-color: #2d3035; }
#mostik-ask button:focus { outline: 2px solid #1d9bd1; outline-offset: 1px; }
#mostik-ask button.ok { background-color: #007a5a; border-color: #007a5a; color: #ffffff; }
#mostik-ask button.ok:hover { background-color: #148567; }
"#;

/// Of GTK itself: drawn in the page's colours, and it tells a window closed from neither answer of two.
#[cfg(target_os = "linux")]
fn show(app: &AppHandle, ask: Ask, answer: Answer) {
    use gtk::prelude::*;
    styled();
    let main = app.get_webview_window("main").and_then(|w| w.gtk_window().ok());
    let most = most_height(main.as_ref());
    let dialog = gtk::Dialog::new();
    dialog.set_widget_name("mostik-ask");
    dialog.set_transient_for(main.as_ref());
    dialog.set_modal(true);
    dialog.set_destroy_with_parent(true);
    // Its size is that of what it shows.
    dialog.set_resizable(false);
    dialog.set_position(gtk::WindowPosition::CenterOnParent);
    // The question is in the window itself.
    dialog.set_title(&super::t(app, "Мостик".into(), "Mostik".into()));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 14);
    body.set_margin_top(22);
    body.set_margin_start(MARGIN);
    // What scrolls reaches the window's right edge, its scroll bar in the margin: see below.
    body.set_margin_bottom(6);
    let top = head(&ask);
    top.set_margin_end(MARGIN);
    body.add(&top);
    let parts = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for part in &ask.parts {
        parts.add(&widget(part));
    }
    let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_propagate_natural_width(true);
    // Room for the scroll bar: GTK draws it over what scrolls, at its right edge, and the frames of warnings and
    // folds reach that edge. The window's margin, or the theme's bar and a gap where that is wider (Breeze's
    // is 16 pixels); measured before the window shows, when it is as wide as it gets.
    let bar = scroll.vscrollbar().map_or(0, |bar| bar.preferred_width().1);
    parts.set_margin_end(MARGIN.max(bar + BAR_GAP));
    // As high as what it shows takes at the width it has (GTK measures wrapped lines at another one), up to
    // [`MAX_HEIGHT`]: an opened fold makes the window higher, a closed one lower.
    // Set after the layout that measured it, not in it: GTK lets a size asked for there go.
    let fit = scroll.clone();
    parts.connect_size_allocate(move |parts, got| {
        // What it needs at its width: it is given at least the height of the place it is in. The width it got is
        // inside its margins, and GTK takes them off the width it is asked about again.
        let width = got.width() + parts.margin_start() + parts.margin_end();
        let (_, needs) = parts.preferred_height_for_width(width);
        let height = needs.min(most);
        if fit.min_content_height() != height {
            let fit = fit.clone();
            gtk::glib::idle_add_local_once(move || fit.set_min_content_height(height));
        }
    });
    scroll.add(&parts);
    // And so from the first: measured at the width it will have, so that it is placed at its size (a part
    // not shown yet has none).
    parts.show_all();
    let (_, width) = parts.preferred_width();
    let (_, height) = parts.preferred_height_for_width(width);
    scroll.set_min_content_height(height.min(most));
    body.add(&scroll);
    dialog.content_area().add(&body);
    let first = dialog.add_button(&ask.first, gtk::ResponseType::No);
    let second = dialog.add_button(&ask.second, gtk::ResponseType::Yes);
    second.style_context().add_class("ok");
    dialog.set_default_response(gtk::ResponseType::No);
    let answer = std::cell::Cell::new(Some(answer));
    dialog.connect_response(move |dialog, response| {
        // Closing the window comes here too, and again as it goes: the first time counts.
        if let Some(answer) = answer.take() {
            let _ = answer.send(match response {
                gtk::ResponseType::No => Choice::First,
                gtk::ResponseType::Yes => Choice::Second,
                _ => Choice::Cancel,
            });
            dialog.close();
        }
    });
    // Which answer Enter gives is seen before any key.
    dialog.set_focus_visible(true);
    dialog.show_all();
    dialog.present();
    // The answer that gives nothing has the focus once the window is there.
    gtk::glib::idle_add_local_once(move || first.grab_focus());
}

/// How high what scrolls may be over `main`: see [`MAX_HEIGHT`].
#[cfg(target_os = "linux")]
fn most_height(main: Option<&gtk::ApplicationWindow>) -> i32 {
    use gtk::prelude::*;
    let display = gtk::gdk::Display::default();
    let monitor = main
        .and_then(|w| w.window())
        .and_then(|w| display.as_ref()?.monitor_at_window(&w))
        .or_else(|| display.as_ref()?.primary_monitor());
    monitor.map_or(MAX_HEIGHT, |m| {
        (m.workarea().height() - AROUND).clamp(MIN_HEIGHT, MAX_HEIGHT)
    })
}

/// The look of [`CSS`], given to the screen once: it reaches only what is in the windows named so.
#[cfg(target_os = "linux")]
fn styled() {
    use gtk::prelude::*;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let provider = gtk::CssProvider::new();
        if provider.load_from_data(CSS.as_bytes()).is_err() {
            return;
        }
        if let Some(screen) = gtk::gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(&screen, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

/// A line of text of class `class`: plain text, never markup, wrapped at the window's width.
#[cfg(target_os = "linux")]
fn label(text: &str, class: &str) -> gtk::Label {
    use gtk::prelude::*;
    let label = gtk::Label::new(Some(text));
    label.set_line_wrap(true);
    label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_max_width_chars(CHARS);
    label.style_context().add_class(class);
    label
}

/// A line of text of class `class`, at most `chars` wide; a point of a list ("• ") wraps under its text, not
/// under the point.
#[cfg(target_os = "linux")]
fn line(text: &str, class: &str, chars: i32) -> gtk::Widget {
    use gtk::prelude::*;
    let Some(rest) = text.strip_prefix("• ") else {
        let line = label(text, class);
        line.set_max_width_chars(chars);
        return line.upcast();
    };
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let point = label("•", class);
    point.set_valign(gtk::Align::Start);
    row.add(&point);
    let rest = label(rest, class);
    rest.set_max_width_chars(chars - 2);
    rest.set_hexpand(true);
    row.add(&rest);
    row.upcast()
}

/// The top of the window: the plugin's picture, the question, and the plugin's name.
#[cfg(target_os = "linux")]
fn head(ask: &Ask) -> gtk::Box {
    use gtk::prelude::*;
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    if let Some(picture) = ask
        .about
        .as_ref()
        .and_then(|(_, icon)| icon.as_deref())
        .and_then(picture)
    {
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.style_context().add_class("icon");
        frame.set_valign(gtk::Align::Center);
        picture.set_margin_top(6);
        picture.set_margin_bottom(6);
        picture.set_margin_start(6);
        picture.set_margin_end(6);
        frame.add(&picture);
        row.add(&frame);
    }
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_valign(gtk::Align::Center);
    text.add(&label(&ask.title, "title"));
    if let Some((name, _)) = &ask.about {
        text.add(&label(name, "sub"));
    }
    row.add(&text);
    row
}

/// The plugin's picture, a PNG file Mostik drew, in the size of [`ICON`].
#[cfg(target_os = "linux")]
fn picture(png: &[u8]) -> Option<gtk::Image> {
    use gtk::gdk_pixbuf::{InterpType, PixbufLoader};
    use gtk::prelude::*;
    let loader = PixbufLoader::new();
    loader.write(png).ok()?;
    loader.close().ok()?;
    let side = ICON - 12;
    let pixbuf = loader.pixbuf()?.scale_simple(side, side, InterpType::Bilinear)?;
    Some(gtk::Image::from_pixbuf(Some(&pixbuf)))
}

/// What a part looks like.
#[cfg(target_os = "linux")]
fn widget(part: &Part) -> gtk::Widget {
    use gtk::prelude::*;
    let padded = |child: &gtk::Widget, class: &str, (v, h): (i32, i32)| {
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.style_context().add_class(class);
        child.set_margin_top(v);
        child.set_margin_bottom(v);
        child.set_margin_start(h);
        child.set_margin_end(h);
        frame.add(child);
        frame.upcast::<gtk::Widget>()
    };
    match part {
        Part::Line(text) => line(text, "line", CHARS),
        Part::Small(text) => label(text, "small").upcast(),
        Part::Warn(text) => padded(&label(text, "warn-text").upcast(), "warn", (8, 12)),
        Part::Gap => {
            let gap = gtk::Box::new(gtk::Orientation::Vertical, 0);
            gap.set_size_request(-1, 2);
            gap.upcast()
        }
        Part::Fold {
            title,
            summary,
            lines,
            open,
        } => {
            let heading = gtk::Box::new(gtk::Orientation::Vertical, 2);
            // As wide as its row, past the arrow and the frame: GTK opens a fold where its title is.
            let title = label(title, "fold-title");
            title.set_width_chars(CHARS - 6);
            heading.add(&title);
            let summary = (!summary.is_empty()).then(|| label(summary, "fold-summary"));
            if let Some(summary) = &summary {
                heading.add(summary);
            }
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
            inner.set_margin_top(6);
            // Under the title, past the arrow.
            inner.set_margin_start(18);
            for text in lines {
                // Under the arrow, as wide as the lines outside: an opened fold does not widen the window.
                inner.add(&line(text.trim_start(), "fold-line", CHARS - 4));
            }
            let expander = gtk::Expander::new(None);
            expander.set_label_widget(Some(&heading));
            // The whole row opens and closes it, not only its words.
            expander.set_label_fill(true);
            expander.add(&inner);
            expander.set_expanded(*open);
            // The summary while it is folded: open, the lines say it all.
            if let Some(summary) = summary {
                summary.set_no_show_all(true);
                summary.set_visible(!open);
                expander.connect_expanded_notify(move |e| summary.set_visible(!e.is_expanded()));
            }
            padded(&expander.upcast(), "fold", (8, 10))
        }
    }
}

/// By the library under the dialog plugin, which of two answers makes the closing of the window one.
#[cfg(not(target_os = "linux"))]
fn show(app: &AppHandle, ask: Ask, answer: Answer) {
    use rfd::{AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
    let text = match &ask.about {
        Some((name, _)) => format!("{name}\n\n{}", plain(&ask.parts)),
        None => plain(&ask.parts),
    };
    let (first, second) = (ask.first, ask.second);
    let mut dialog = AsyncMessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(&ask.title)
        .set_description(&text)
        .set_buttons(MessageButtons::OkCancelCustom(first.clone(), second.clone()));
    if let Some(main) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&main);
    }
    let shown = dialog.show();
    std::thread::spawn(move || {
        let _ = answer.send(match tauri::async_runtime::block_on(shown) {
            MessageDialogResult::Custom(label) if label == first => Choice::First,
            MessageDialogResult::Custom(label) if label == second => Choice::Second,
            _ => Choice::Cancel,
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_s_text_has_nothing_that_ends_it() {
        assert_eq!(dialog_text("50% «a»\0 %n"), "50% «a» %n");
    }

    #[test]
    fn a_text_goes_into_parts_and_back_as_it_was() {
        let text = "Одна строка.\n⚠ Предупреждение.\n\nЕщё абзац.";
        let parts = Part::of_text(text);
        assert_eq!(
            parts,
            [
                Part::Line("Одна строка.".into()),
                Part::Warn("⚠ Предупреждение.".into()),
                Part::Gap,
                Part::Line("Ещё абзац.".into()),
            ]
        );
        assert_eq!(plain(&parts), text);
        let fold = Part::Fold {
            title: "Команды".into(),
            summary: "/a".into(),
            lines: vec!["  /a x".into()],
            open: false,
        };
        assert_eq!(plain(&[fold, Part::Small("ID: x".into())]), "Команды:\n  /a x\nID: x");
    }
}
