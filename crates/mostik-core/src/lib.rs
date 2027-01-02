//! Mostik domain model.
//!
//! The types depend neither on the Telemost transport nor on the UI:
//! `mostik-yandex` builds them and `mostik-ui` renders them. [`event`] holds the live events
//! (what changed in the chats); the rest of what the backend and the UI send each other is in
//! `mostik-ipc`.

pub mod apply;
pub mod custom_emoji;
pub mod event;
pub mod feed;
#[cfg(test)]
mod fuzz;
pub mod links;
pub mod markup;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod model;
pub mod reactions;
pub mod receipts;
pub mod scheduled;
pub mod spelling;
pub mod split;
pub mod stickers;
#[cfg(test)]
pub mod testing;

pub use model::*;
