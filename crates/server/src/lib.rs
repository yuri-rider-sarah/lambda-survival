//! The authoritative game server: loaded world, chunk streaming and persistence, tick loop.
//!
//! The dedicated-server binary and (later) the client's integrated server both drive a
//! [`Server`].
//!
//! - [`world`]: loaded chunks and block access (tick thread only, lock-free).
//! - [`streaming`]: tickets and the decision of which chunks to load and unload.
//! - `io`: background loading, generation and saving.
//! - `clients`: connected clients: handshake, message dispatch, chunk, change, item and
//!   inventory sending.
//! - `player`: players' inventories and actions (breaking and placing blocks), checked.
//! - `items`: loose items in the world: physics, pickup, despawning.
//! - [`server`]: the tick loop and coordination.
//! - `setup`: opening or creating worlds.

mod clients;
mod io;
mod items;
mod player;
pub mod server;
mod setup;
pub mod streaming;
pub mod world;

pub use server::{Command, Server, ServerConfig, ServerHandle};
pub use setup::open_or_create_world;
pub use streaming::{Ticket, TicketId};
pub use world::{BlockAccessError, World};
