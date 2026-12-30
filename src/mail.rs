//! The mail layer: reading, searching, tagging, composing and sending mail
//! through notmuch, with no UI. Nothing here uses GPUI or a module outside
//! `crate::mail`; `layers.rs` tests that.

pub mod addresses;
pub mod attachments;
pub mod autosave;
pub mod calendar;
pub mod compose;
pub mod crypto;
pub mod editor;
pub mod filters;
pub mod find;
pub mod html2text;
pub mod message;
pub mod notmuch_db;
pub mod paths;
pub mod query_history;
pub mod recipients;
pub mod subject;
pub mod tag_complete;
pub mod uuencode;
