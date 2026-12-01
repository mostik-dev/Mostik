//! The windows of the system the plugins ask the user in: two answers, the first one gives nothing, and
//! neither does closing the window.

use tauri::{AppHandle, Manager};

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
    let [title, message, first, second] = [title, message, first, second].map(|s| dialog_text(&s));
    let (tx, rx) = tokio::sync::oneshot::channel();
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || show(&handle, &title, &message, first, second, tx));
    if shown.is_err() {
        return Choice::Cancel;
    }
    rx.await.unwrap_or(Choice::Cancel)
}

type Answer = tokio::sync::oneshot::Sender<Choice>;

/// Of GTK itself: what the dialog plugin shows tells a window closed from neither answer of two.
#[cfg(target_os = "linux")]
fn show(app: &AppHandle, title: &str, message: &str, first: String, second: String, answer: Answer) {
    use gtk::prelude::*;
    let main = app.get_webview_window("main").and_then(|w| w.gtk_window().ok());
    let dialog = gtk::MessageDialog::new(
        main.as_ref(),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Warning,
        gtk::ButtonsType::None,
        title,
    );
    // The question is in the window itself.
    dialog.set_title(&super::t(app, "Мостик".into(), "Mostik".into()));
    dialog.set_secondary_text(Some(message));
    dialog.add_button(&first, gtk::ResponseType::No);
    dialog.add_button(&second, gtk::ResponseType::Yes);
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
    dialog.show_all();
    dialog.present();
}

/// By the library under the dialog plugin, which of two answers makes the closing of the window one.
#[cfg(not(target_os = "linux"))]
fn show(app: &AppHandle, title: &str, message: &str, first: String, second: String, answer: Answer) {
    use rfd::{AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
    let mut dialog = AsyncMessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(title)
        .set_description(message)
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
}
