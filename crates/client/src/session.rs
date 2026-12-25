//! What the interface plays in: an engine of its own (single-player), or a predicting replica
//! kept in step with a server (multiplayer). Both look the same from the interface.

use lambda_engine::entities::{EntityId, LooseItem};
use lambda_engine::inventory::InventoryAction;
use lambda_engine::player::{Appearance, Player};
use lambda_engine::{Changes, Engine, PlayerId, PlayerInput, World};
use lambda_net::Remote;
use lambda_world::Content;

pub enum Session {
    Local { engine: Box<Engine>, player: PlayerId },
    Remote(Box<Remote>),
}

impl Session {
    pub fn content(&self) -> &Content {
        match self {
            Session::Local { engine, .. } => engine.content(),
            Session::Remote(remote) => remote.replica().content(),
        }
    }

    pub fn world(&self) -> &World {
        match self {
            Session::Local { engine, .. } => engine.world(),
            Session::Remote(remote) => remote.replica().world(),
        }
    }

    pub fn player(&self) -> &Player {
        match self {
            Session::Local { engine, player } => engine.player(*player).expect("player in the game"),
            Session::Remote(remote) => remote.replica().player(),
        }
    }

    /// The loose items to show.
    pub fn items(&self) -> Vec<(EntityId, &LooseItem)> {
        match self {
            Session::Local { engine, .. } => engine.entities().items().collect(),
            Session::Remote(remote) => remote.replica().items().collect(),
        }
    }

    /// The other players, as shown at `clock` (ticks of [`clock`](Self::clock), fractional
    /// between ticks).
    pub fn others(&self, clock: f64) -> Vec<(PlayerId, Appearance)> {
        match self {
            Session::Local { engine, player } => {
                engine.players().filter(|p| p.id() != *player).map(|p| (p.id(), p.appearance())).collect()
            }
            Session::Remote(remote) => remote.replica().others(clock),
        }
    }

    /// Game time in ticks.
    pub fn game_time(&self) -> u64 {
        match self {
            Session::Local { engine, .. } => engine.game_time(),
            Session::Remote(remote) => remote.replica().game_time(),
        }
    }

    /// A steady clock (ticks), for animations: unlike the game time, it doesn't jump when a
    /// remote session's estimate of the server's time changes.
    pub fn clock(&self) -> u64 {
        match self {
            Session::Local { engine, .. } => engine.game_time(),
            Session::Remote(remote) => remote.replica().clock(),
        }
    }

    /// How fast to tick (1 is real time): a server may have the client's clock run a little
    /// slow for a while.
    pub fn pace(&self) -> f64 {
        match self {
            Session::Local { .. } => 1.0,
            Session::Remote(remote) => remote.pace(),
        }
    }

    /// Notifies a remote session that the frame loop dropped `ticks` after a stall so its clock
    /// stays in step with the server.
    pub fn skip_ticks(&mut self, ticks: u64) {
        if let Session::Remote(remote) = self {
            remote.skip_ticks(ticks);
        }
    }

    /// Whether everything around the player has been loaded and lit.
    pub fn is_loaded(&self) -> bool {
        match self {
            Session::Local { engine, .. } => engine.is_idle(),
            Session::Remote(remote) => {
                let world = remote.replica().world();
                world.loaded_count() > 0 && world.unlit_count() == 0
            }
        }
    }

    /// Advances one tick with the player's controls as given.
    pub fn tick(&mut self, input: PlayerInput) -> anyhow::Result<Changes> {
        match self {
            Session::Local { engine, player } => {
                engine.set_input(*player, input);
                engine.tick()
            }
            Session::Remote(remote) => {
                remote.replica_mut().set_input(input);
                remote.tick()
            }
        }
    }

    /// Does something with the inventory.
    pub fn inventory_action(&mut self, action: InventoryAction) {
        let result = match self {
            Session::Local { engine, player } => engine.inventory_action(*player, action),
            Session::Remote(remote) => {
                let result = remote.replica_mut().inventory_action(action);
                remote.flush();
                result
            }
        };
        if let Err(refusal) = result {
            log::debug!("inventory action {action:?} refused: {refusal}");
        }
    }

    /// Saves and stops the engine, or gracefully disconnects from the server.
    pub fn close(self) -> anyhow::Result<()> {
        match self {
            Session::Local { engine, .. } => engine.shutdown(),
            Session::Remote(remote) => {
                remote.close();
                Ok(())
            }
        }
    }
}
