//! macOS notifications over `NSUserNotificationCenter`, on the main thread. Deprecated, but its successor shows
//! nothing of an app that is not signed.
#![allow(deprecated)]

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSImage;
use objc2_foundation::{
    NSString, NSUUID, NSUserNotification, NSUserNotificationCenter, NSUserNotificationCenterDelegate,
    NSUserNotificationDefaultSoundName,
};
use tauri::AppHandle;
use tokio::sync::mpsc::UnboundedReceiver;

use super::worker::Request;
use super::{Notice, SYSTEM_SOUND_NAME, system_plays};

pub(super) fn run(app: &AppHandle, mut requests: UnboundedReceiver<Request>) -> Result<(), String> {
    while let Some(request) = requests.blocking_recv() {
        // What is asked of the system about the sound may take a while: not on the main thread.
        let sound = match &request {
            Request::Show(notice, ..) => sound(&notice.sound),
            Request::Close(_) => None,
        };
        let handle = app.clone();
        app.run_on_main_thread(move || {
            let Some(main) = MainThreadMarker::new() else { return };
            CENTER.with(|center| {
                let center = center.get_or_init(|| Center::new(handle, main));
                match request {
                    Request::Show(notice, photo, told) => {
                        center.show(notice, photo, sound);
                        // The system says nothing of a notification it does not show.
                        if let Some(told) = told {
                            let _ = told.send(Ok(()));
                        }
                    }
                    Request::Close(conversation) => center.close(&conversation),
                }
            });
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The sound for the system to play with the notification, if any: Mostik plays the others itself.
fn sound(id: &str) -> Option<String> {
    let named = system_plays(id);
    if named.is_none() {
        crate::sound::play(id);
    }
    named.filter(|_| crate::sound::due())
}

thread_local! {
    /// Of the main thread.
    static CENTER: OnceCell<Retained<Center>> = const { OnceCell::new() };
}

/// A notification on show, and what a click on it opens.
struct Shown {
    notification: Retained<NSUserNotification>,
    extra: serde_json::Map<String, serde_json::Value>,
}

struct Ivars {
    app: AppHandle,
    /// By conversation.
    shown: RefCell<HashMap<String, Shown>>,
}

define_class!(
    // SAFETY: `NSObject` asks nothing of its subclasses, and `Center` does not implement `Drop`.
    /// Shows the notifications and hears the clicks on them.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MostikNotifications"]
    #[ivars = Ivars]
    struct Center;

    // SAFETY: the protocol has no requirements of its own.
    unsafe impl NSObjectProtocol for Center {}

    // SAFETY: the methods have the signatures the protocol declares.
    unsafe impl NSUserNotificationCenterDelegate for Center {
        #[unsafe(method(userNotificationCenter:didActivateNotification:))]
        fn clicked(&self, center: &NSUserNotificationCenter, notification: &NSUserNotification) {
            center.removeDeliveredNotification(notification);
            let id = notification.identifier();
            let mut shown = self.ivars().shown.borrow_mut();
            let of = shown.iter().find(|(_, s)| s.notification.identifier() == id);
            let Some(conversation) = of.map(|(conversation, _)| conversation.clone()) else {
                return;
            };
            let Some(Shown { extra, .. }) = shown.remove(&conversation) else {
                return;
            };
            let app = self.ivars().app.clone();
            // Not from inside the handler: it brings up the main window.
            tauri::async_runtime::spawn(async move { crate::notification_tapped(&app, &extra) });
        }

        /// macOS keeps back the notifications of the app in front, unless told to show them. Mostik itself sends
        /// none while its window is in focus, only the example of the preferences.
        #[unsafe(method(userNotificationCenter:shouldPresentNotification:))]
        fn shows_in_front(&self, _center: &NSUserNotificationCenter, _notification: &NSUserNotification) -> bool {
            true
        }
    }
);

impl Center {
    fn new(app: AppHandle, main: MainThreadMarker) -> Retained<Self> {
        // The system has no centre for a program without a bundle, as in development.
        let _ = mac_notification_sys::set_application(if tauri::is_dev() {
            "com.apple.Terminal"
        } else {
            &app.config().identifier
        });
        let this = Self::alloc(main).set_ivars(Ivars {
            app,
            shown: RefCell::default(),
        });
        // SAFETY: the designated initializer of `NSObject`.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // SAFETY: the delegate is not retained there, but `CENTER` keeps it for as long as Mostik runs.
        unsafe { system().setDelegate(Some(ProtocolObject::from_ref(&*this))) };
        this
    }

    fn show(&self, notice: Notice, photo: Option<String>, sound: Option<String>) {
        self.close(&notice.conversation);
        let notification = NSUserNotification::new();
        notification.setIdentifier(Some(&NSUUID::new().UUIDString()));
        notification.setTitle(Some(&NSString::from_str(&notice.title)));
        notification.setInformativeText(Some(&NSString::from_str(&notice.body)));
        notification.setHasActionButton(false);
        if let Some(name) = sound {
            if name == SYSTEM_SOUND_NAME {
                // SAFETY: a constant of the system.
                notification.setSoundName(Some(unsafe { NSUserNotificationDefaultSoundName }));
            } else {
                notification.setSoundName(Some(&NSString::from_str(&name)));
            }
        }
        let photo =
            photo.and_then(|path| NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&path)));
        if let Some(photo) = photo {
            // SAFETY: the setter of a property of this type, which the bindings leave out.
            let () = unsafe { msg_send![&*notification, setContentImage: &*photo] };
        }
        system().deliverNotification(&notification);
        let shown = Shown {
            notification,
            extra: notice.extra,
        };
        self.ivars().shown.borrow_mut().insert(notice.conversation, shown);
    }

    fn close(&self, conversation: &str) {
        let shown = self.ivars().shown.borrow_mut().remove(conversation);
        if let Some(Shown { notification, .. }) = shown {
            system().removeDeliveredNotification(&notification);
        }
    }
}

fn system() -> Retained<NSUserNotificationCenter> {
    NSUserNotificationCenter::defaultUserNotificationCenter()
}
