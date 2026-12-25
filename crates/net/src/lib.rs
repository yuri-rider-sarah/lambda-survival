//! Multiplayer: the messages between clients and a server, how they travel, and both ends of a
//! connection (design doc §12).
//!
//! - [`protocol`]: the messages.
//! - [`link`]: connections as the game sees them (with optional simulated latency).
//! - [`latency`]: simulated latency that changes over time.
//! - [`quic`]: links over QUIC.
//! - [`host`]: the server's side: players' connections to an [`lambda_engine::Engine`].
//! - `playback`: the server playing back a client's inputs.
//! - [`remote`]: the client's side: a [`lambda_engine::Replica`] kept in step with the server.

pub mod chunk_codec;
pub mod host;
pub mod latency;
pub mod link;
mod playback;
pub mod protocol;
pub mod quic;
pub mod remote;

pub use host::{Host, ServerLink};
pub use latency::Latency;
pub use link::{Link, memory_pair};
pub use remote::{ClientLink, Remote};
