//! `opencode-client` — the opencode server protocol client used by the
//! harbour-opencode-companion Sailfish app.
//!
//! Pure Rust, no Qt: everything except [`client`] (HTTP/SSE IO) is unit
//! testable on a host. The Sailfish binary crate owns the Qt bridge and the
//! worker thread; this crate owns the wire protocol and the feed state.

pub mod client;
pub mod feed;
pub mod json;
pub mod settings;
pub mod sse;
pub mod stats;
pub mod types;

pub use client::Client;
pub use feed::{full_part_text, Feed, FeedState};
pub use json::nested_payload;
pub use settings::Settings;
pub use types::{EventEnvelope, Message, ServerInfo, Session};
