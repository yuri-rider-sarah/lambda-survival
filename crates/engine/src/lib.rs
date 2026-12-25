//! The engine: the world and everything that happens in it. It loads, generates, lights and
//! saves the world, moves players and entities, and checks and carries out what players do.
//! The game's interface drives it in single-player; in multiplayer a dedicated server drives
//! one and clients run predicting copies ([`Replica`]).
//!
//! - [`engine`]: the [`Engine`]: ticking, players joining, administrative commands.
//! - [`world`]: loaded columns with their light; block access; changes.
//! - [`player`]: players' controls, movement and hands.
//! - [`action`]: what players do, checked before it takes effect.
//! - [`entities`]: things in the world that move or act by themselves (loose items).
//! - [`replica`]: a client's predicting copy of the world (multiplayer).
//! - [`physics`], [`raycast`], [`interaction`], [`inventory`]: the rules.
//! - [`streaming`]: tickets and the decision of which chunks to load and unload.
//! - `io`: background loading, generation and saving.
//! - `setup`: opening or creating worlds; `upgrade`: upgrading them to a newer generator.

pub mod action;
pub mod engine;
pub mod entities;
pub mod interaction;
pub mod inventory;
mod io;
pub mod physics;
pub mod player;
pub mod raycast;
pub mod replica;
mod setup;
pub mod streaming;
pub mod sync;
mod upgrade;
pub mod world;

pub use action::{Action, Refusal};
pub use engine::{Command, Engine, EngineConfig, MAX_LOAD_RADIUS};
pub use player::{Control, PlayerId, PlayerInput};
pub use replica::Replica;
pub use setup::{NewWorld, OpenedWorld, open_or_create_world};
pub use streaming::{Ticket, TicketId};
pub use world::{BlockAccessError, Changes, World};
