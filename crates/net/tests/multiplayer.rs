//! A server and a client over an in-memory link with simulated latency: the client predicts,
//! the server decides.

use crossbeam_channel::{Sender, unbounded};
use glam::DVec3;
use lambda_engine::inventory::InventoryAction;
use lambda_engine::{Action, Engine, EngineConfig};
use lambda_net::{ClientLink, Host, Remote, ServerLink, memory_pair};
use lambda_save::{WorldMeta, WorldSave};
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, BlockState, Content, WorldShape};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One-way delay of the simulated link.
const DELAY: Duration = Duration::from_millis(50);

type Job = Box<dyn FnOnce(&mut Engine) + Send>;

/// Keeps a loop at the game's tick rate, whatever each iteration takes (as the real client and
/// server do), so the client's and server's clocks run at the same rate.
struct Pacer(Instant);

impl Pacer {
    fn new() -> Self {
        Self(Instant::now())
    }

    fn wait(&mut self) {
        self.0 += TICK_DURATION;
        let now = Instant::now();
        if self.0 > now {
            std::thread::sleep(self.0 - now);
        }
    }
}

/// A server ticking on its own thread.
struct Server {
    connect: Sender<ServerLink>,
    jobs: Sender<Job>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(content: &Content) -> Self {
        let meta = WorldMeta::new("T", 1, WorldShape::new(64, 32).unwrap(), "dev");
        let config = EngineConfig { spawn_radius: 0, io_threads: 2, ..EngineConfig::default() };
        let mut engine = Engine::new(content.clone(), WorldSave::in_memory(), meta, config).unwrap();
        let (connect, incoming) = unbounded();
        let (jobs, job_rx) = unbounded::<Job>();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || {
                let mut host = Host::new(incoming);
                let mut pacer = Pacer::new();
                while !stop.load(Ordering::Relaxed) {
                    for job in job_rx.try_iter() {
                        job(&mut engine);
                    }
                    host.receive(&mut engine);
                    let changes = engine.tick().unwrap();
                    host.send(&engine, &changes);
                    pacer.wait();
                }
                engine.shutdown().unwrap();
            }
        });
        Self { connect, jobs, stop, thread: Some(thread) }
    }

    fn connect(&self) -> ClientLink {
        self.connect_with_delay(DELAY)
    }

    /// A link delaying everything by `delay` each way.
    fn connect_with_delay(&self, delay: Duration) -> ClientLink {
        let (client, server) = memory_pair();
        self.connect.send(server.with_delay(delay)).unwrap();
        client.with_delay(delay)
    }

    /// Runs `job` on the server's engine and waits for it.
    fn run<T: Send + 'static>(&self, job: impl FnOnce(&mut Engine) -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        self.jobs.send(Box::new(move |e| tx.send(job(e)).unwrap())).unwrap();
        rx.recv().unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

/// Ticks the client until `done`, at about the game's rate.
fn run_until(client: &mut Remote, done: impl Fn(&Remote) -> bool) {
    let start = Instant::now();
    let mut pacer = Pacer::new();
    while !done(client) {
        client.tick().unwrap();
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
        pacer.wait();
    }
}

/// The block the server's world has at `pos`.
fn server_block(server: &Server, pos: BlockPos) -> Option<BlockState> {
    server.run(move |e| e.world().block(pos).ok())
}

#[test]
fn predicted_actions_are_confirmed_or_undone() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client = Remote::join(server.connect(), content.clone(), "Ann", 1).unwrap();
    let granite = content.blocks.default_state_of("granite");
    let glass = content.blocks.default_state_of("glass");

    // A granite platform high up, with Ann standing on it.
    let target = BlockPos::new(18, 16, 100);
    server.run(move |e| {
        for x in 10..24 {
            for y in 10..24 {
                e.world_mut().set_block(BlockPos::new(x, y, 100), granite).unwrap();
            }
        }
    });
    let feet = DVec3::new(16.5, 16.5, 101.0);
    client.replica_mut().player_mut().place_eye(feet + DVec3::Z * 1.62);
    run_until(&mut client, |c| c.replica().world().block(target) == Ok(granite));

    // Breaking happens at once on the client, and later on the server.
    client.replica_mut().act(Action::Break { pos: target, block: granite }).unwrap();
    assert_eq!(client.replica().world().block(target), Ok(BlockState::AIR));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1));
    run_until(&mut client, |c| c.replica().pending_count() == 0);
    assert_eq!(server_block(&server, target), Some(BlockState::AIR));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1));

    // The server changes a block before the client's action on it arrives: the action is
    // refused, and the client ends up with the server's block.
    let other = BlockPos::new(19, 16, 100);
    server.run(move |e| e.world_mut().set_block(other, glass).unwrap());
    client.replica_mut().act(Action::Break { pos: other, block: granite }).unwrap();
    assert_eq!(client.replica().world().block(other), Ok(BlockState::AIR), "predicted");
    run_until(&mut client, |c| c.replica().pending_count() == 0);
    assert_eq!(client.replica().world().block(other), Ok(glass));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1), "no second drop");

    // A thrown item appears at once, and the server's turns out to be the same one.
    client
        .replica_mut()
        .inventory_action(InventoryAction::Click { slot: 0, button: lambda_engine::inventory::Click::Primary })
        .unwrap();
    client.replica_mut().inventory_action(InventoryAction::DropCursor { whole_stack: true }).unwrap();
    let seeds = |c: &Remote| c.replica().loose_items().iter().map(|(_, item)| item.seed()).collect::<Vec<_>>();
    let thrown = seeds(&client);
    assert_eq!(thrown.len(), 1);
    run_until(&mut client, |c| c.replica().pending_count() == 0);
    let ids: Vec<_> = client.replica().loose_items().iter().map(|(id, _)| id).collect();
    let on_server: Vec<_> = server.run(|e| e.loose_items().iter().map(|(id, _)| id).collect());
    assert_eq!(ids, on_server, "known by the server's id");
    assert_eq!(seeds(&client), thrown, "the same item, looking the same");
    // While it flies and lands, the server's states of it are what the client predicted. (It may
    // have been corrected once, when the server's version arrived: the server throws it from
    // the pose it last received, which can be a tick older than the client's.)
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        client.tick().unwrap();
        pacer.wait();
    }
    assert!(client.replica().corrected_items() <= 1, "{} corrections", client.replica().corrected_items());
}

#[test]
fn players_come_back_where_they_left() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let eye = DVec3::new(40.5, 10.5, 120.0);
    {
        let mut client = Remote::join(server.connect(), content.clone(), "Bob", 1).unwrap();
        let player = client.replica_mut().player_mut();
        player.set_mode(lambda_engine::player::MoveMode::Fly);
        player.place_eye(eye);
        let start = Instant::now();
        while start.elapsed() < DELAY * 4 {
            client.tick().unwrap();
            pacer.wait();
        }
        assert!(Remote::join(server.connect(), content.clone(), "Bob", 1).is_err(), "already in the game");
    }
    // Leaving is noticed once the link closes.
    let start = Instant::now();
    while server.run(|e| e.players().count()) > 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        pacer.wait();
    }
    let client = Remote::join(server.connect(), content, "Bob", 1).unwrap();
    assert!((client.replica().player().eye() - eye).length() < 1e-9);
}

#[test]
fn quick_successive_actions_stay_predicted() {
    let mut pacer = Pacer::new();
    use lambda_engine::inventory::{Click, HOTBAR_START};
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client =
        Remote::join(server.connect_with_delay(Duration::from_millis(250)), content.clone(), "Cy", 1).unwrap();
    let granite = content.blocks.default_state_of("granite");
    let dirt = content.blocks.default_state_of("dirt");
    let floor = BlockPos::new(18, 16, 100);
    server.run(move |e| {
        e.world_mut().set_block(floor, granite).unwrap();
        e.execute(lambda_engine::Command::Give { item: "dirt".into(), count: 1 }).unwrap();
    });
    // Hovering next to the block (there's nothing to stand on up there).
    let player = client.replica_mut().player_mut();
    player.set_mode(lambda_engine::player::MoveMode::Fly);
    player.place_eye(DVec3::new(16.5, 16.5, 102.62));
    run_until(&mut client, |c| {
        c.replica().world().block(floor) == Ok(granite) && c.replica().player().inventory().slot(0).is_some()
    });
    let r = client.replica_mut();
    r.inventory_action(InventoryAction::Click { slot: 0, button: Click::Primary }).unwrap();
    r.inventory_action(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary }).unwrap();

    // Place a block and break it again soon after: it must not come back while the server
    // catches up with the two actions (it reaches the server's place first).
    let pos = BlockPos::new(18, 16, 101);
    let place = Action::Place {
        target: floor,
        face: lambda_world::Face::Up,
        pos,
        block: dirt,
        replaced: BlockState::AIR,
        slot: 0,
    };
    r.act(place).unwrap();
    for _ in 0..10 {
        client.tick().unwrap();
        pacer.wait();
    }
    assert_eq!(client.replica().world().block(pos), Ok(dirt));
    client.replica_mut().act(Action::Break { pos, block: dirt }).unwrap();
    let start = Instant::now();
    while client.replica().pending_count() > 0 {
        client.tick().unwrap();
        assert_eq!(client.replica().world().block(pos), Ok(BlockState::AIR), "after {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        pacer.wait();
    }
    assert_eq!(server_block(&server, pos), Some(BlockState::AIR));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1), "the dirt came back");
}

#[test]
fn the_clock_keeps_pace_through_a_stall() {
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client = Remote::join(server.connect(), content, "Di", 1).unwrap();
    let lead = |c: &Remote| c.replica().game_time() as i64 - c.replica().clock() as i64;
    let mut pacer = Pacer::new();
    for _ in 0..90 {
        client.tick().unwrap();
        pacer.wait();
    }
    let (clock, before) = (client.replica().clock(), lead(&client));

    // The game stalls for a second (as when the window is dragged).
    std::thread::sleep(Duration::from_secs(1));
    client.tick().unwrap();
    assert!(client.replica().clock() >= clock + 55, "skipped ahead: {} → {}", clock, client.replica().clock());
    let mut pacer = Pacer::new();
    for _ in 0..30 {
        client.tick().unwrap();
        pacer.wait();
    }
    assert!((lead(&client) - before).abs() <= 2, "the lead stays put: {before} → {}", lead(&client));
}

#[test]
fn players_see_each_other() {
    use lambda_engine::PlayerInput;
    use lambda_engine::inventory::{Click, HOTBAR_START};
    use lambda_engine::player::{HandInput, MoveMode};
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let granite = content.blocks.default_state_of("granite");
    let floor = BlockPos::new(18, 16, 100);
    let mut ann = Remote::join(server.connect(), content.clone(), "Ann", 1).unwrap();
    // (Once the column has loaded.)
    while !server.run(move |e| e.world_mut().set_block(floor, granite).is_ok()) {
        std::thread::sleep(TICK_DURATION);
    }
    server.run(|e| e.execute(lambda_engine::Command::Give { item: "dirt".into(), count: 1 }).unwrap());
    let mut bob = Remote::join(server.connect(), content.clone(), "Bob", 1).unwrap();
    // Ann hovers by the block, looking down at it.
    let eye = DVec3::new(18.5, 16.5, 102.62);
    let player = ann.replica_mut().player_mut();
    player.set_mode(MoveMode::Fly);
    player.place_eye(eye);
    let mut pacer = Pacer::new();
    let mut tick_both = |ann: &mut Remote, bob: &mut Remote| {
        ann.tick().unwrap();
        bob.tick().unwrap();
        pacer.wait();
    };
    let start = Instant::now();
    while ann.replica().player().inventory().slot(0).is_none() || ann.replica().world().block(floor) != Ok(granite) {
        tick_both(&mut ann, &mut bob);
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
    }
    let r = ann.replica_mut();
    r.inventory_action(InventoryAction::Click { slot: 0, button: Click::Primary }).unwrap();
    r.inventory_action(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary }).unwrap();
    // Ann starts breaking the block (slowly: granite takes a while).
    let dig =
        PlayerInput { hands: HandInput { breaking: true, placing: false }, pitch: -1.5, ..PlayerInput::default() };
    ann.replica_mut().set_input(dig);

    // Bob sees her there, holding the dirt, breaking the block.
    let dirt = content.items.by_name("dirt").unwrap();
    let start = Instant::now();
    loop {
        tick_both(&mut ann, &mut bob);
        let seen = bob.replica().others(bob.replica().clock() as f64);
        if let [(id, appearance)] = seen[..]
            && appearance.held == Some(dirt)
            && appearance.pose.breaking.is_some_and(|b| b.pos == floor)
        {
            assert_eq!(bob.replica().other_name(id), Some("Ann"));
            assert!((appearance.pose.eye - eye).length() < 1e-6, "{:?}", appearance.pose.eye);
            assert!(appearance.pose.swing.is_some(), "swinging while breaking");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "Bob sees {seen:?}");
    }

    // Once she leaves, she's gone.
    drop(ann);
    let start = Instant::now();
    while !bob.replica().others(bob.replica().clock() as f64).is_empty() {
        bob.tick().unwrap();
        assert!(start.elapsed() < Duration::from_secs(10), "Ann is still there");
        std::thread::sleep(TICK_DURATION);
    }
}
