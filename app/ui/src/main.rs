//! Mostik user interface (Leptos CSR, compiled to wasm).

mod app;
mod bridge;
mod compose;
mod custom;
mod editor;
mod emoji;
mod folders;
mod hidden;
mod i18n;
mod icons;
mod keys;
mod modal;
mod opened;
mod ops;
mod order;
mod ring;
mod settings;
mod storage;
mod text_edit;
mod time;
mod undo;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(app::App);
}
