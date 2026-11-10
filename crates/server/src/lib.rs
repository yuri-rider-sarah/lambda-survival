//! The authoritative game server: loaded world, chunk streaming and persistence, tick loop.
//!
//! The dedicated-server binary and (later) the client's integrated server both drive a
//! [`Server`].
//!
//! - [`world`]: loaded chunks and block access (tick thread only, lock-free).
//! - [`streaming`]: tickets and the decision of which chunks to load and unload.
//! - `io`: background loading, generation and saving.
//! - [`server`]: the tick loop and coordination.

mod io;
pub mod server;
pub mod streaming;
pub mod world;

pub use server::{Command, Server, ServerConfig, ServerHandle};
pub use streaming::{Ticket, TicketId};
pub use world::{BlockAccessError, World};
