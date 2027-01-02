//! Windows notifications: toasts built here, as only a toast with a tag can be replaced and closed later.

use std::hash::{DefaultHasher, Hash, Hasher};

use tauri::AppHandle;
use tokio::sync::mpsc::UnboundedReceiver;
use windows::Data::Xml::Dom::{XmlDocument, XmlElement};
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows_core::{HSTRING, IInspectable, Result, h};

use super::worker::Request;
use super::{Notice, system_plays};

/// PowerShell's AppUserModelID.
const POWERSHELL: &str = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

/// All of Mostik's toasts are in this group.
const GROUP: &str = "mostik";

pub(super) fn run(app: &AppHandle, mut requests: UnboundedReceiver<Request>) -> std::result::Result<(), String> {
    // Only an installed app has an AppUserModelID of its own.
    let built = std::env::current_exe().is_ok_and(|exe| {
        exe.parent()
            .is_some_and(|dir| dir.ends_with("target/debug") || dir.ends_with("target/release"))
    });
    let id = HSTRING::from(if built { POWERSHELL } else { &app.config().identifier });
    while let Some(request) = requests.blocking_recv() {
        match request {
            Request::Show(notice, photo, told) => {
                let result = show(app, &id, notice, photo).map_err(|e| e.to_string());
                match told {
                    Some(told) => drop(told.send(result)),
                    None => {
                        if let Err(e) = result {
                            eprintln!("notification not shown: {e}");
                        }
                    }
                }
            }
            // An error when the user has dismissed it already.
            Request::Close(conversation) => drop(close(&id, &conversation)),
        }
    }
    Ok(())
}

fn show(app: &AppHandle, id: &HSTRING, notice: Notice, photo: Option<String>) -> Result<()> {
    let named = system_plays(&notice.sound);
    if named.is_none() {
        crate::sound::play(&notice.sound);
    }
    let silent = named.filter(|_| crate::sound::due()).is_none();
    let content = content(&notice.title, &notice.body, photo.as_deref(), silent)?;
    let toast = ToastNotification::CreateToastNotification(&content)?;
    // A toast of the same tag and group goes, and this one pops up anew.
    toast.SetTag(&tag(&notice.conversation))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    let app = app.clone();
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            crate::notification_tapped(&app, &notice.extra);
            Ok(())
        },
    ))?;
    ToastNotificationManager::CreateToastNotifierWithId(id)?.Show(&toast)
}

/// Off the screen and out of the notification centre.
fn close(id: &HSTRING, conversation: &str) -> Result<()> {
    ToastNotificationManager::History()?.RemoveGroupedTagWithId(&tag(conversation), &HSTRING::from(GROUP), id)
}

/// A tag holds 64 characters, 16 on older systems: the IDs of chats are longer.
fn tag(conversation: &str) -> HSTRING {
    let mut hasher = DefaultHasher::new();
    conversation.hash(&mut hasher);
    HSTRING::from(format!("{:016x}", hasher.finish()))
}

fn content(title: &str, body: &str, photo: Option<&str>, silent: bool) -> Result<XmlDocument> {
    let xml = XmlDocument::new()?;
    let within = |parent: &XmlElement, name: &HSTRING| -> Result<XmlElement> {
        let child = xml.CreateElement(name)?;
        parent.AppendChild(&child)?;
        Ok(child)
    };
    let toast = xml.CreateElement(h!("toast"))?;
    xml.AppendChild(&toast)?;
    let binding = within(&within(&toast, h!("visual"))?, h!("binding"))?;
    binding.SetAttribute(h!("template"), h!("ToastGeneric"))?;
    if let Some(photo) = photo {
        // In the place of the app's icon, square, as in Mostik.
        let image = within(&binding, h!("image"))?;
        image.SetAttribute(h!("placement"), h!("appLogoOverride"))?;
        image.SetAttribute(h!("src"), &HSTRING::from(format!("file:///{photo}")))?;
    }
    for text in [title, body] {
        within(&binding, h!("text"))?.SetInnerText(&HSTRING::from(text))?;
    }
    if silent {
        within(&toast, h!("audio"))?.SetAttribute(h!("silent"), h!("true"))?;
    }
    Ok(xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toast_has_the_photo_in_place_of_the_icon() {
        let of = |photo, silent| {
            content("title", "body", photo, silent)
                .unwrap()
                .GetXml()
                .unwrap()
                .to_string()
        };
        let texts = "<text>title</text><text>body</text>";
        assert_eq!(
            of(None, false),
            format!(r#"<toast><visual><binding template="ToastGeneric">{texts}</binding></visual></toast>"#)
        );
        let image = r#"<image placement="appLogoOverride" src="file:///C:\a b.png"/>"#;
        assert_eq!(
            of(Some(r"C:\a b.png"), true),
            format!(
                r#"<toast><visual><binding template="ToastGeneric">{image}{texts}</binding></visual><audio silent="true"/></toast>"#
            )
        );
    }

    #[test]
    fn the_texts_are_no_markup() {
        let written = ["Anna & Co", "<b>hi</b>"];
        let content = content(written[0], written[1], None, false).unwrap();
        let texts = content.GetElementsByTagName(h!("text")).unwrap();
        for (i, text) in (0..).zip(written) {
            assert_eq!(texts.Item(i).unwrap().InnerText().unwrap(), text);
        }
    }

    #[test]
    fn a_tag_is_short_and_of_one_conversation() {
        let chat = tag(&format!("chat:{}", "0123456789".repeat(9)));
        assert_eq!(chat.len(), 16);
        assert_ne!(chat, tag("chat:a"));
        assert_eq!(tag("chat:a"), tag("chat:a"));
    }
}
