//! A server and a client over an in-memory link with simulated latency: the client predicts,
//! the server decides.

use crossbeam_channel::{Sender, unbounded};
use glam::DVec3;
use lambda_engine::inventory::{Click, HOTBAR_START, InventoryAction};
use lambda_engine::player::{HandInput, MoveInput};
use lambda_engine::{Engine, EngineConfig, PlayerInput};
use lambda_net::{ClientLink, Host, Remote, ServerLink, memory_pair};
use lambda_save::{WorldMeta, WorldSave};
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, BlockState, Content, WorldShape};
use lambda_worldgen::{GenParams, Hills, WorldGenerator};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One-way delay of the simulated link.
const DELAY: Duration = Duration::from_millis(50);

type Job = Box<dyn FnOnce(&mut Engine) + Send>;

/// Keeps a loop at the game's tick rate, whatever each iteration takes, so the client's and
/// server's clocks run at the same rate. A client's pacer that falls far behind (the loop
/// stalled, or did something else for a while) drops the time missed rather than running
/// iterations back to back, as the real client does; the server's catches up, as the real
/// server does.
struct Pacer {
    next: Instant,
    catch_up: bool,
}

/// How far behind (ticks) a client's pacer may fall before it drops the time missed.
const PACER_MAX_LAG: u32 = 3;

impl Pacer {
    fn new() -> Self {
        Self { next: Instant::now(), catch_up: false }
    }

    fn server() -> Self {
        Self { next: Instant::now(), catch_up: true }
    }

    /// Waits for the next tick.
    fn wait(&mut self) {
        self.wait_at(1.0);
    }

    /// Waits for the next tick of a clock running at `pace` times real time.
    fn wait_at(&mut self, pace: f64) {
        self.next += TICK_DURATION.div_f64(pace);
        let now = Instant::now();
        if self.next > now {
            std::thread::sleep(self.next - now);
        } else if !self.catch_up && now - self.next > TICK_DURATION * PACER_MAX_LAG {
            self.next = now;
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
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let generator = Arc::new(Hills::new(params, content));
        let meta = WorldMeta::new("T", params.seed, params.shape, generator.version());
        let config = EngineConfig { spawn_radius: 0, io_threads: 2, ..EngineConfig::default() };
        let mut engine = Engine::new(content.clone(), WorldSave::in_memory(), meta, generator, config).unwrap();
        let (connect, incoming) = unbounded();
        let (jobs, job_rx) = unbounded::<Job>();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || {
                let mut host = Host::new(incoming);
                let mut pacer = Pacer::server();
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

/// Ticks the client until `done`, at the game's rate.
fn run_until(client: &mut Remote, pacer: &mut Pacer, done: impl Fn(&Remote) -> bool) {
    let start = Instant::now();
    while !done(client) {
        client.tick().unwrap();
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
        pacer.wait_at(client.pace());
    }
}

/// The block the server's world has at `pos`.
fn server_block(server: &Server, pos: BlockPos) -> Option<BlockState> {
    server.run(move |e| e.world().block(pos).ok())
}

/// Sets blocks on the server (once their columns have loaded).
fn set_blocks(server: &Server, blocks: Vec<(BlockPos, BlockState)>) {
    let start = Instant::now();
    while !server.run({
        let blocks = blocks.clone();
        move |e| blocks.iter().all(|&(pos, state)| e.set_block(pos, state).is_ok())
    }) {
        assert!(start.elapsed() < Duration::from_secs(10), "columns not loaded");
        std::thread::sleep(TICK_DURATION);
    }
}

/// Moves a player on the server so their eyes are at `eye` (their client follows).
fn teleport(server: &Server, name: &'static str, eye: DVec3) {
    server.run(move |e| {
        let id = e.players().find(|p| p.name() == name).expect("in the game").id();
        e.player_mut(id).unwrap().place_eye(eye);
    });
}

/// The controls looking from `eye` towards `point`, with the hands as given.
fn aim(eye: DVec3, point: DVec3, hands: HandInput) -> PlayerInput {
    let d = point - eye;
    let yaw = d.y.atan2(d.x) as f32;
    let pitch = d.z.atan2(d.truncate().length()) as f32;
    PlayerInput { yaw, pitch, hands, ..PlayerInput::default() }
}

/// The controls of a player flying (and keeping still).
fn flying() -> PlayerInput {
    PlayerInput { movement: MoveInput { fly: true, ..MoveInput::default() }, ..PlayerInput::default() }
}

const BREAK: HandInput = HandInput { breaking: true, placing: false };
const PLACE: HandInput = HandInput { breaking: false, placing: true };

/// A granite platform at z = 100, from 10 to 23 in x and y.
fn platform(content: &Content, state: &str) -> Vec<(BlockPos, BlockState)> {
    let state = content.blocks.default_state_of(state);
    (10..24).flat_map(|x| (10..24).map(move |y| (BlockPos::new(x, y, 100), state))).collect()
}

#[test]
fn predicted_actions_are_confirmed_or_undone() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client = Remote::join(server.connect(), content.clone(), "Ann", 1).unwrap();
    let granite = content.blocks.default_state_of("granite");
    let glass = content.blocks.default_state_of("glass");

    // Ann standing on a granite platform high up.
    set_blocks(&server, platform(&content, "granite"));
    let eye = DVec3::new(16.5, 16.5, 101.0 + 1.62);
    teleport(&server, "Ann", eye);
    let target = BlockPos::new(18, 16, 100);
    run_until(&mut client, &mut pacer, |c| {
        c.replica().world().block(target) == Ok(granite) && c.replica().player().eye().distance(eye) < 1e-9
    });
    for _ in 0..30 {
        client.tick().unwrap();
        pacer.wait();
    }
    let corrections = client.replica().corrected_player();

    // Holding the button on a block breaks it at once on the client, and later on the server.
    let top = |pos: BlockPos| DVec3::new(pos.x as f64 + 0.5, pos.y as f64 + 0.5, pos.z as f64 + 1.0);
    client.replica_mut().set_input(aim(eye, top(target), BREAK));
    run_until(&mut client, &mut pacer, |c| c.replica().world().block(target) == Ok(BlockState::AIR));
    client.replica_mut().set_input(aim(eye, top(target), HandInput::default()));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1));
    run_until(&mut client, &mut pacer, |c| c.replica().pending_count() == 0);
    assert_eq!(server_block(&server, target), Some(BlockState::AIR));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1));
    assert_eq!(client.replica().corrected_player(), corrections, "the server's simulation is the client's");

    // The server changes a block before playback reaches the client's break of it: the server's
    // hands didn't break granite, so the break is refused, and the client ends up with the
    // server's block.
    let other = BlockPos::new(19, 16, 100);
    client.replica_mut().set_input(aim(eye, top(other), BREAK));
    run_until(&mut client, &mut pacer, |c| c.replica().world().block(other) == Ok(BlockState::AIR));
    server.run(move |e| e.set_block(other, glass).unwrap());
    client.replica_mut().set_input(aim(eye, top(other), HandInput::default()));
    run_until(&mut client, &mut pacer, |c| c.replica().pending_count() == 0);
    assert_eq!(client.replica().world().block(other), Ok(glass));
    assert_eq!(client.replica().player().inventory().slot(0).map(|s| s.count), Some(1), "no second drop");

    // A thrown item appears at once, and the server's turns out to be the same one.
    let r = client.replica_mut();
    r.inventory_action(InventoryAction::Click { slot: 0, button: Click::Primary }).unwrap();
    r.inventory_action(InventoryAction::DropCursor { whole_stack: true }).unwrap();
    let seeds = |c: &Remote| c.replica().entities().iter().map(|(_, entity)| entity.seed()).collect::<Vec<_>>();
    let thrown = seeds(&client);
    assert_eq!(thrown.len(), 1);
    run_until(&mut client, &mut pacer, |c| c.replica().pending_count() == 0);
    let ids: Vec<_> = client.replica().entities().iter().map(|(id, _)| id).collect();
    let on_server: Vec<_> = server.run(|e| e.entities().iter().map(|(id, _)| id).collect());
    assert_eq!(ids, on_server, "known by the server's id");
    assert_eq!(seeds(&client), thrown, "the same item, looking the same");
    // The server threw it from the same place (the player's state after the same tick), so its
    // states while it flies and lands are the ones the client predicted.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        client.tick().unwrap();
        pacer.wait();
    }
    assert_eq!(client.replica().corrected_entities(), 0);
}

#[test]
fn the_server_simulates_the_player_as_predicted() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client = Remote::join(server.connect(), content.clone(), "Eve", 1).unwrap();
    set_blocks(&server, platform(&content, "granite"));
    let eye = DVec3::new(16.5, 16.5, 101.0 + 1.62);
    teleport(&server, "Eve", eye);
    run_until(&mut client, &mut pacer, |c| c.replica().player().eye().distance(eye) < 1e-9);
    for _ in 0..30 {
        client.tick().unwrap();
        pacer.wait();
    }
    let corrections = client.replica().corrected_player();

    // Walking round in circles and jumping: the server's simulation agrees exactly.
    let mut input = PlayerInput::default();
    input.movement.forward = 1.0;
    input.movement.vertical.up = true;
    input.movement.vertical.up_last = true;
    for i in 0..120 {
        input.yaw = i as f32 * std::f32::consts::TAU / 120.0;
        client.replica_mut().set_input(input);
        client.tick().unwrap();
        pacer.wait();
    }
    // (Long enough for the last jump to land, also on the server, which plays it back later.)
    client.replica_mut().set_input(PlayerInput::default());
    for _ in 0..120 {
        client.tick().unwrap();
        pacer.wait();
    }
    assert_eq!(client.replica().corrected_player(), corrections);
    let on_server = |server: &Server| server.run(|e| e.players().next().unwrap().eye());
    assert_eq!(client.replica().player().eye(), on_server(&server));

    // The floor goes, by the server's hand: the server's simulation had Eve fall while the
    // client still had her standing, and the client follows the server.
    set_blocks(&server, platform(&content, "air"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        client.tick().unwrap();
        pacer.wait();
    }
    assert!(client.replica().corrected_player() > corrections);
    let fallen = client.replica().player().eye();
    assert!(fallen.z < 100.0, "{fallen}");
    assert_eq!(fallen, on_server(&server));
}

#[test]
fn a_block_placed_where_the_client_walked_corrects_it_at_once() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let delay = Duration::from_millis(250);
    let mut client = Remote::join(server.connect_with_delay(delay), content.clone(), "Gus", 1).unwrap();
    set_blocks(&server, platform(&content, "granite"));
    let eye = DVec3::new(16.5, 16.5, 101.0 + 1.62);
    teleport(&server, "Gus", eye);
    run_until(&mut client, &mut pacer, |c| c.replica().player().eye() == eye);
    for _ in 0..30 {
        client.tick().unwrap();
        pacer.wait();
    }
    let corrections = client.replica().corrected_player();

    // Gus walks east. Once his client has him past x = 19, a wall goes up there on the server,
    // where the server's simulation of him (a round trip behind) hasn't got to yet.
    let mut walk = PlayerInput::default();
    walk.movement.forward = 1.0;
    client.replica_mut().set_input(walk);
    run_until(&mut client, &mut pacer, |c| c.replica().player().body().pos.x > 19.0);
    let granite = content.blocks.default_state_of("granite");
    let wall: Vec<_> =
        (19..22).flat_map(|x| (14..19).flat_map(move |y| (101..103).map(move |z| BlockPos::new(x, y, z)))).collect();
    let built = server.run({
        let wall = wall.clone();
        move |e| {
            let gus = e.players().next().unwrap().body().pos.x;
            for &pos in &wall {
                e.set_block(pos, granite).unwrap();
            }
            gus
        }
    });
    assert!(built < 19.0 - 0.3, "the server's Gus was in the way: {built}");

    // The moment the wall reaches his client, Gus is where the server will have him: stopped by
    // it, not inside.
    run_until(&mut client, &mut pacer, |c| c.replica().world().block(wall[0]) == Ok(granite));
    let x = client.replica().player().body().pos.x;
    assert!(x <= 19.0 - 0.3 + 1e-9, "inside the wall: {x}");

    // And the server's states, when they come, agree.
    client.replica_mut().set_input(PlayerInput::default());
    for _ in 0..120 {
        client.tick().unwrap();
        pacer.wait();
    }
    assert_eq!(client.replica().corrected_player(), corrections);
    let on_server = server.run(|e| e.players().next().unwrap().eye());
    assert_eq!(client.replica().player().eye(), on_server);
}

#[test]
fn players_come_back_where_they_left() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let eye = DVec3::new(40.5, 10.5, 120.0);
    {
        let mut client = Remote::join(server.connect(), content.clone(), "Bob", 1).unwrap();
        client.replica_mut().set_input(flying());
        teleport(&server, "Bob", eye);
        run_until(&mut client, &mut pacer, |c| c.replica().player().eye() == eye);
        for _ in 0..10 {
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
    assert_eq!(client.replica().player().eye(), eye);
}

#[test]
fn quick_successive_actions_stay_predicted() {
    let mut pacer = Pacer::new();
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client =
        Remote::join(server.connect_with_delay(Duration::from_millis(250)), content.clone(), "Cy", 1).unwrap();
    let granite = content.blocks.default_state_of("granite");
    let dirt = content.blocks.default_state_of("dirt");
    let floor = BlockPos::new(18, 16, 100);
    set_blocks(&server, vec![(floor, granite)]);
    server.run(|e| e.execute(lambda_engine::Command::Give { item: "dirt".into(), count: 1 }).unwrap());
    // Hovering next to the block (there's nothing to stand on up there).
    let eye = DVec3::new(16.5, 16.5, 102.62);
    client.replica_mut().set_input(flying());
    teleport(&server, "Cy", eye);
    run_until(&mut client, &mut pacer, |c| {
        c.replica().world().block(floor) == Ok(granite)
            && c.replica().player().inventory().slot(0).is_some()
            && c.replica().player().eye() == eye
    });
    let r = client.replica_mut();
    r.inventory_action(InventoryAction::Click { slot: 0, button: Click::Primary }).unwrap();
    r.inventory_action(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary }).unwrap();

    // Place a block on top of the floor and break it again soon after: it must not come back
    // while the server catches up with the two actions (it reaches the server's place first).
    // (Aiming at the top of the floor block hits the side of the placed one.)
    let pos = BlockPos::new(18, 16, 101);
    let at = |hands| PlayerInput { movement: flying().movement, ..aim(eye, DVec3::new(18.5, 16.5, 101.0), hands) };
    client.replica_mut().set_input(at(PLACE));
    client.tick().unwrap();
    client.replica_mut().set_input(at(HandInput::default()));
    assert_eq!(client.replica().world().block(pos), Ok(dirt));
    for _ in 0..10 {
        client.tick().unwrap();
        pacer.wait();
    }
    assert_eq!(client.replica().world().block(pos), Ok(dirt));
    client.replica_mut().set_input(at(BREAK));
    run_until(&mut client, &mut pacer, |c| c.replica().world().block(pos) == Ok(BlockState::AIR));
    client.replica_mut().set_input(at(HandInput::default()));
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
fn a_queue_longer_than_needed_drains_away() {
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let mut client = Remote::join(server.connect(), content, "Fay", 1).unwrap();
    let mut pacer = Pacer::new();
    for _ in 0..120 {
        client.tick().unwrap();
        pacer.wait_at(client.pace());
    }
    assert_eq!(client.pace(), 1.0);
    // The client runs ahead for a moment (as after a delay spike): its ticks wait at the server
    // longer than they need to, so it slows down until they don't.
    for _ in 0..10 {
        client.tick().unwrap();
    }
    let start = Instant::now();
    let mut slowed_ticks = 0u32;
    // Wait at least past the 2s delay window so the pre-burst samples expire even if an earlier
    // warmup jitter blip briefly slowed pacing first, then keep running until pacing settles.
    while start.elapsed() < Duration::from_secs(3) || slowed_ticks == 0 || client.pace() < 1.0 {
        client.tick().unwrap();
        let pace = client.pace();
        if pace < 1.0 {
            slowed_ticks += 1;
        }
        pacer.wait_at(pace);
        assert!(start.elapsed() < Duration::from_secs(15), "still draining after {slowed_ticks} slowed ticks");
    }
    // About 10 ticks of real time made up at the slower pace (> 2s of slowed ticks).
    assert!(slowed_ticks > 120, "only slowed for {slowed_ticks} ticks");
}

#[test]
fn players_see_each_other() {
    let content = Content::load_default().unwrap();
    let server = Server::start(&content);
    let granite = content.blocks.default_state_of("granite");
    let floor = BlockPos::new(18, 16, 100);
    let mut ann = Remote::join(server.connect(), content.clone(), "Ann", 1).unwrap();
    // (Once the column has loaded.)
    while !server.run(move |e| e.set_block(floor, granite).is_ok()) {
        std::thread::sleep(TICK_DURATION);
    }
    server.run(|e| e.execute(lambda_engine::Command::Give { item: "dirt".into(), count: 1 }).unwrap());
    let mut bob = Remote::join(server.connect(), content.clone(), "Bob", 1).unwrap();
    // Ann hovers by the block, looking down at it.
    let eye = DVec3::new(18.5, 16.5, 102.62);
    ann.replica_mut().set_input(flying());
    teleport(&server, "Ann", eye);
    let mut pacer = Pacer::new();
    let mut tick_both = |ann: &mut Remote, bob: &mut Remote| {
        ann.tick().unwrap();
        bob.tick().unwrap();
        pacer.wait();
    };
    let start = Instant::now();
    while ann.replica().player().inventory().slot(0).is_none()
        || ann.replica().world().block(floor) != Ok(granite)
        || ann.replica().player().eye() != eye
    {
        tick_both(&mut ann, &mut bob);
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
    }
    let r = ann.replica_mut();
    r.inventory_action(InventoryAction::Click { slot: 0, button: Click::Primary }).unwrap();
    r.inventory_action(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary }).unwrap();
    // Ann starts breaking the block (slowly: granite takes a while).
    let dig = PlayerInput { hands: BREAK, pitch: -1.5, ..flying() };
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
