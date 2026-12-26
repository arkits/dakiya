//! dakiya's mail engine. The server is the archive; the disk is a bounded cache.
//!
//! Start with [`Mail`]: it owns the configuration, the local store and the
//! server connections, and it is what both the CLI and the app talk to.

pub mod config;
pub mod discover;
pub mod html;
mod imap;
mod mail;
pub mod mime;
mod net;
pub mod oauth;
mod pop;
pub mod query;
pub mod secrets;
pub mod send;
pub mod store;
mod trackers;

pub use config::{Account, AccountColor, Auth, Config, Protocol, Provider, Security, Server, Settings, Storage};
pub use mail::{Event, Mail, SearchResult};
pub use mime::{AttachmentInfo, Body};
pub use send::Draft;
pub use store::{CATEGORIES, Envelope, Folder, Role, StorageStats};
