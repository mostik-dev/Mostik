//! The system's "Do not disturb": in it the system hides notifications and their sounds, but knows nothing of a
//! sound Mostik plays itself, which must then keep silent on its own (see `sound.rs`).

/// Whether the system keeps back Mostik's notifications now. "No" where it cannot be told: better a sound too many
/// than messages missed. Asks other processes and may take a moment: not for the main thread.
pub fn on() -> bool {
    system::on()
}

#[cfg(target_os = "linux")]
mod system {
    use std::process::Command;

    use webkit2gtk::gio::{self, BusType, DBusCallFlags};
    use webkit2gtk::glib::{ToVariant, Variant};

    pub fn on() -> bool {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        server_says()
            .or_else(|| set_in(&desktop, dbus, gsettings))
            .unwrap_or(false)
    }

    /// The notification servers that tell it themselves: KDE Plasma, dunst and SwayNotificationCenter.
    fn server_says() -> Option<bool> {
        const SERVER: &str = "org.freedesktop.Notifications";
        const PATH: &str = "/org/freedesktop/Notifications";
        const SWAYNC: &str = "org.erikreider.swaync.cc";
        let property = |interface: &str, name: &str| {
            let args = (interface, name).to_variant();
            dbus((SERVER, PATH), "org.freedesktop.DBus.Properties", "Get", Some(&args))
        };
        property(SERVER, "Inhibited")
            .or_else(|| property("org.dunstproject.cmd0", "paused"))
            .or_else(|| dbus((SWAYNC, "/org/erikreider/swaync/cc"), SWAYNC, "GetDnd", None))
    }

    type Dbus = fn((&str, &str), &str, &str, Option<&Variant>) -> Option<bool>;
    type GSettings = fn(&str, &str) -> Option<bool>;

    /// The desktops that keep it in their settings, by the names in `desktop` (`XDG_CURRENT_DESKTOP`).
    pub(super) fn set_in(desktop: &str, dbus: Dbus, gsettings: GSettings) -> Option<bool> {
        let is = |name: &str| desktop.split(':').any(|d| d.eq_ignore_ascii_case(name));
        if is("XFCE") {
            let args = ("xfce4-notifyd", "/do-not-disturb").to_variant();
            let xfconf = "org.xfce.Xfconf";
            dbus((xfconf, "/org/xfce/Xfconf"), xfconf, "GetProperty", Some(&args))
        } else if is("Budgie") {
            // Names GNOME as well, but has a server of its own.
            let server = ("org.budgie_desktop.Notifications", "/org/budgie_desktop/Notifications");
            dbus(server, "org.buddiesofbudgie.budgie.Dispatcher", "GetDoNotDisturb", None)
        } else if is("X-Cinnamon") {
            gsettings("org.cinnamon.desktop.notifications", "display-notifications").map(|shown| !shown)
        } else if is("MATE") {
            gsettings("org.mate.NotificationDaemon", "do-not-disturb")
        } else if is("Pantheon") {
            gsettings("io.elementary.notifications", "do-not-disturb")
        } else if is("GNOME") {
            gsettings("org.gnome.desktop.notifications", "show-banners").map(|shown| !shown)
        } else {
            None
        }
    }

    /// The yes or no that `method` of the object `at` (bus name, path) answers with; none if it does not.
    fn dbus(at: (&str, &str), interface: &str, method: &str, args: Option<&Variant>) -> Option<bool> {
        let bus = gio::bus_get_sync(BusType::Session, None::<&gio::Cancellable>).ok()?;
        let reply = bus
            .call_sync(
                Some(at.0),
                at.1,
                interface,
                method,
                args,
                None,
                DBusCallFlags::NO_AUTO_START,
                1000,
                None::<&gio::Cancellable>,
            )
            .ok()?;
        let answer = reply.try_child_value(0)?;
        // A method gives the yes or no itself, a property has it in a variant.
        answer.get().or_else(|| answer.as_variant()?.get())
    }

    /// A yes or no of GSettings, by the system's own tool: the library in the AppImage does not see the user's
    /// settings, only the defaults.
    fn gsettings(schema: &str, key: &str) -> Option<bool> {
        let mut command = Command::new("gsettings");
        command.args(["get", schema, key]);
        crate::appimage::outside(&mut command);
        let answer = command.output().ok().filter(|o| o.status.success())?;
        String::from_utf8(answer.stdout).ok()?.trim().parse().ok()
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;

    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager, ToastNotificationMode};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_core::{HSTRING, s, w};

    pub fn on() -> bool {
        turned_off().unwrap_or(false) || mode().or_else(old_mode).unwrap_or(false)
    }

    /// Whether the user has turned off the notifications of Mostik, or of every app.
    fn turned_off() -> Option<bool> {
        let id = HSTRING::from(mostik_plugin_api::runner::places::IDENTIFIER);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&id).ok()?;
        Some(notifier.Setting().ok()? != NotificationSetting::Enabled)
    }

    /// "Do not disturb" as Windows 11 tells it, from 24H2 on.
    fn mode() -> Option<bool> {
        let mode = ToastNotificationManager::GetDefault().ok()?.NotificationMode().ok()?;
        Some(mode != ToastNotificationMode::Unrestricted)
    }

    /// The same before 24H2, on Windows 10 too ("Focus assist"). No documented call tells it there; this one is
    /// what Slack asks (the package `windows-focus-assist`): a state the shell publishes, 0 when it is off.
    fn old_mode() -> Option<bool> {
        /// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED`.
        const QUIET_HOURS: [u32; 2] = [0xA3BF_1C75, 0x0D83_063E];
        type NtQueryWnfStateData = unsafe extern "system" fn(
            name: *const [u32; 2],
            type_id: *const c_void,
            scope: *const c_void,
            stamp: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
        // SAFETY: ntdll is loaded in every process and stays loaded.
        let query = unsafe { GetProcAddress(GetModuleHandleW(w!("ntdll.dll")).ok()?, s!("NtQueryWnfStateData")) }?;
        // SAFETY: the function has had this signature since Windows 8.
        let query: NtQueryWnfStateData = unsafe { std::mem::transmute(query) };
        let (mut stamp, mut profile, mut size) = (0_u32, 0_u32, size_of::<u32>() as u32);
        // SAFETY: the pointers live through the call, `size` is that of `profile`; the two nulls are optional.
        let status = unsafe {
            query(
                &QUIET_HOURS,
                std::ptr::null(),
                std::ptr::null(),
                &mut stamp,
                (&raw mut profile).cast(),
                &mut size,
            )
        };
        (status >= 0).then_some(profile != 0)
    }
}

/// macOS tells no app whether a Focus is on: there the system plays Mostik's sounds (see `backend/notify.rs`).
#[cfg(not(any(target_os = "linux", windows)))]
mod system {
    pub fn on() -> bool {
        false
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::system::set_in;

    #[test]
    fn each_desktop_is_asked_in_its_own_way() {
        // `show-banners` and `display-notifications` are off in "Do not disturb", the others on.
        let on = |desktop| {
            set_in(
                desktop,
                |(name, _), _, _, _| Some(["org.xfce.Xfconf", "org.budgie_desktop.Notifications"].contains(&name)),
                |_, key| Some(key == "do-not-disturb"),
            )
        };
        for desktop in [
            "GNOME",
            "ubuntu:GNOME",
            "Budgie:GNOME",
            "X-Cinnamon",
            "MATE",
            "XFCE",
            "Pantheon",
        ] {
            assert_eq!(on(desktop), Some(true), "{desktop}");
        }
        assert_eq!(on("sway"), None);
        assert_eq!(on(""), None);
    }
}
