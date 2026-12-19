//! Vault Runner, browser edition: the game logic, compiled to WebAssembly with Emscripten.
//!
//! The page (static/game.js) calls the exported `vr_*` functions: it feeds key presses and the
//! clock in, and draws the state this module exposes. Libraries used here:
//!   Playgrid    maze generation, seeded random numbers, A* for the guards
//!   Hostwell    tick-driven scheduler (player and guard timing, spawns), queued event bus,
//!               LRU route cache, console logger
//!   Dataforge   builds the JSON body for a leaderboard submission
//!   Packetra    reads `?seed=` from the page URL (shared maps)
//!
//! three_d.rs builds the levels and guard routes for the 3D version (static/3d/).

use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;

mod three_d;

use dataforge as df;
use hostwell as hw;
use packetra as pk;
use playgrid as pg;

const W: i32 = 37; // odd sizes so the maze has walls on every even row and column
const H: i32 = 21;
const GUNS_PER_LEVEL: usize = 2;
const SHOTS_PER_GUN: i32 = 2;
const KILL_POINTS: i64 = 25;
const FLOOR: i32 = 0;
const WALL: i32 = 1;
const PLAYER_STEP_MS: u64 = 130;
const SPAWN_EVERY_MS: u64 = 25_000;
const CHASE_RANGE: i32 = 8;

const PLAYING: i32 = 1;
const OVER: i32 = 2;

type Spot = (i32, i32);

struct Guard {
    pos: Spot,
    waypoint: Option<Spot>,
    chasing: bool,
}

struct Game {
    seed: u32,
    level: i32,
    score: i64,
    status: i32,
    rng: pg::pg_rng,
    grid: *mut pg::pg_grid,
    path: Vec<pg::pg_point>,
    tiles: Vec<u8>,
    player: Spot,
    exit: Spot,
    gems: Vec<Spot>,
    gems_total: i32,
    guns: Vec<Spot>,
    /// Shots left (each gun picked up adds SHOTS_PER_GUN; kept from level to level).
    ammo: i32,
    kills: i32,
    guards: Vec<Guard>,
    held: i32,
    queued: i32,
    now: f64,
    game_ms: f64,
    level_started_ms: f64,
    guard_step_ms: u64,
    next_level: bool,
    /// Debug freeze (vr_freeze): guards, spawns and the level clock stop until this game time.
    frozen_until_ms: f64,
    bus: *mut hw::hw_event_bus,
    kinds: Kinds,
    scheduler: *mut hw::hw_scheduler,
    cache: *mut hw::hw_cache,
    log: *mut hw::hw_logger,
    events: Vec<String>,
    state: Vec<i32>,
}

#[derive(Clone, Copy, Default)]
struct Kinds {
    gem: hw::hw_event_type,
    exit: hw::hw_event_type,
    caught: hw::hw_event_type,
    spawn: hw::hw_event_type,
    level: hw::hw_event_type,
    gun: hw::hw_event_type,
    kill: hw::hw_event_type,
}

thread_local! {
    static OUT: RefCell<CString> = RefCell::new(CString::default());
}
static mut GAME: *mut Game = ptr::null_mut(); // the page is single-threaded

fn cs(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("no NUL")
}

/// Keeps `text` alive until the next call and returns a pointer the page can read.
fn out(text: String) -> *const c_char {
    OUT.with(|o| {
        *o.borrow_mut() = cs(&text);
        o.borrow().as_ptr()
    })
}

fn game() -> Option<*mut Game> {
    let g = unsafe { GAME };
    (!g.is_null()).then_some(g)
}

// --------------------------------------------------------------------------- Hostwell glue
unsafe extern "C" fn on_event(user_data: *mut c_void, event: *const hw::hw_event) -> hw::hw_event_action {
    let g = &mut *(user_data as *mut Game);
    let e = &*event;
    let payload = if e.payload.is_null() { String::new() } else { CStr::from_ptr(e.payload.cast()).to_string_lossy().into_owned() };
    let k = g.kinds;
    let name = if e.type_ == k.gem {
        g.score += 10;
        "gem"
    } else if e.type_ == k.exit {
        let seconds = ((g.game_ms - g.level_started_ms) / 1000.0) as i64;
        g.score += 100 * i64::from(g.level) + 2 * (90 - seconds).max(0); // level bonus + speed bonus
        "exit"
    } else if e.type_ == k.caught {
        g.status = OVER;
        "caught"
    } else if e.type_ == k.spawn {
        "spawn"
    } else if e.type_ == k.gun {
        g.ammo += SHOTS_PER_GUN;
        "gun"
    } else if e.type_ == k.kill {
        g.score += KILL_POINTS;
        g.kills += 1;
        "kill"
    } else {
        "level"
    };
    let (key, value, msg) = (cs("detail"), cs(&payload), cs(name));
    let fields = [hw::hw_log_str(key.as_ptr(), value.as_ptr())];
    let _ = hw::hw_log(g.log, hw::HW_LOG_INFO, msg.as_ptr(), fields.as_ptr(), fields.len());
    g.events.push(format!("{name} {payload}"));
    hw::HW_EVENT_CONTINUE
}

unsafe extern "C" fn player_task(user_data: *mut c_void, _id: u64, _now: u64) {
    player_step(&mut *(user_data as *mut Game));
}

unsafe extern "C" fn guard_task(user_data: *mut c_void, _id: u64, _now: u64) {
    guard_step(&mut *(user_data as *mut Game));
}

unsafe extern "C" fn spawn_task(user_data: *mut c_void, _id: u64, _now: u64) {
    let g = &mut *(user_data as *mut Game);
    if g.status != PLAYING || g.guards.len() >= 12 || g.frozen() {
        return;
    }
    let spot = g.far_spot(12);
    g.guards.push(Guard { pos: spot, waypoint: None, chasing: false });
    g.post(g.kinds.spawn, &g.guards.len().to_string());
}

impl Game {
    /// Events are queued while the scheduler runs and delivered afterwards (see vr_tick).
    fn post(&self, kind: hw::hw_event_type, payload: &str) {
        let data = cs(payload);
        let bytes = data.as_bytes_with_nul();
        unsafe {
            let _ = hw::hw_event_bus_post(self.bus, kind, bytes.as_ptr().cast(), bytes.len());
        }
    }

    fn rand(&mut self, lo: i32, hi: i32) -> i32 {
        unsafe { pg::pg_rng_range(&mut self.rng, lo, hi) }
    }

    fn walkable(&self, (x, y): Spot) -> bool {
        unsafe { pg::pg_grid_get(self.grid, x, y, WALL) == FLOOR }
    }

    fn random_floor(&mut self) -> Spot {
        loop {
            let spot = (self.rand(1, W - 2), self.rand(1, H - 2));
            if self.walkable(spot) {
                return spot;
            }
        }
    }

    /// A floor tile at least `distance` steps (Manhattan) from the player.
    fn far_spot(&mut self, distance: i32) -> Spot {
        for _ in 0..500 {
            let spot = self.random_floor();
            if manhattan(spot, self.player) >= distance && spot != self.exit {
                return spot;
            }
        }
        self.random_floor()
    }

    /// Next step from `from` towards `to` along an A* path, remembered in the route cache.
    fn step_towards(&mut self, from: Spot, to: Spot) -> Spot {
        let key = format!("{}:{},{}>{},{}", self.level, from.0, from.1, to.0, to.1);
        let mut value = [0u8; 16];
        let mut size = 0usize;
        unsafe {
            if hw::hw_cache_get(self.cache, key.as_ptr().cast(), key.len(), value.as_mut_ptr().cast(), value.len(), &mut size) == hw::HW_OK {
                let text = String::from_utf8_lossy(&value[..size]).into_owned();
                if let Some((x, y)) = text.split_once(',') {
                    if let (Ok(x), Ok(y)) = (x.parse(), y.parse()) {
                        return (x, y);
                    }
                }
            }
            let mut length = 0usize;
            let status = pg::pg_path_find(
                self.grid,
                pg::pg_point { x: from.0, y: from.1 },
                pg::pg_point { x: to.0, y: to.1 },
                ptr::null(),
                self.path.as_mut_ptr(),
                self.path.len(),
                &mut length,
            );
            let step = if status == pg::PG_OK && length > 1 { (self.path[1].x, self.path[1].y) } else { from };
            let text = format!("{},{}", step.0, step.1);
            let _ = hw::hw_cache_put(self.cache, key.as_ptr().cast(), key.len(), text.as_ptr().cast(), text.len(), 0);
            step
        }
    }

    fn build_level(&mut self) {
        unsafe {
            pg::pg_rng_seed(&mut self.rng, u64::from(self.seed) * 1000 + self.level as u64);
            pg::pg_grid_fill(self.grid, WALL);
            // Carve a maze (depth-first, from the top-left cell) ...
            let mut stack = vec![(1, 1)];
            let _ = pg::pg_grid_set(self.grid, 1, 1, FLOOR);
            while let Some(&(x, y)) = stack.last() {
                let mut options = Vec::new();
                for (dx, dy) in [(0, -2), (0, 2), (-2, 0), (2, 0)] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx > 0 && nx < W - 1 && ny > 0 && ny < H - 1 && pg::pg_grid_get(self.grid, nx, ny, FLOOR) == WALL {
                        options.push((dx, dy));
                    }
                }
                if options.is_empty() {
                    stack.pop();
                    continue;
                }
                let (dx, dy) = options[self.rand(0, options.len() as i32 - 1) as usize];
                let _ = pg::pg_grid_set(self.grid, x + dx / 2, y + dy / 2, FLOOR);
                let _ = pg::pg_grid_set(self.grid, x + dx, y + dy, FLOOR);
                stack.push((x + dx, y + dy));
            }
            // ... then knock out some walls so there are loops to escape around.
            for y in 1..H - 1 {
                for x in 1..W - 1 {
                    let wall = pg::pg_grid_get(self.grid, x, y, FLOOR) == WALL;
                    let across = self.walkable((x - 1, y)) && self.walkable((x + 1, y));
                    let down = self.walkable((x, y - 1)) && self.walkable((x, y + 1));
                    if wall && (across ^ down) && self.rand(0, 99) < 14 {
                        let _ = pg::pg_grid_set(self.grid, x, y, FLOOR);
                    }
                }
            }
        }
        self.player = (1, 1);
        self.exit = (W - 2, H - 2);
        self.gems.clear();
        self.gems_total = 5 + self.level;
        while (self.gems.len() as i32) < self.gems_total {
            let spot = self.random_floor();
            if spot != self.player && spot != self.exit && !self.gems.contains(&spot) {
                self.gems.push(spot);
            }
        }
        self.guns.clear();
        while self.guns.len() < GUNS_PER_LEVEL {
            let spot = self.random_floor();
            if spot != self.player && spot != self.exit && !self.gems.contains(&spot) && !self.guns.contains(&spot) {
                self.guns.push(spot);
            }
        }
        self.guards.clear();
        for _ in 0..(1 + self.level).min(8) {
            let spot = self.far_spot(14);
            self.guards.push(Guard { pos: spot, waypoint: None, chasing: false });
        }
        for y in 0..H {
            for x in 0..W {
                self.tiles[(y * W + x) as usize] = u8::from(!self.walkable((x, y)));
            }
        }
        self.guard_step_ms = 400u64.saturating_sub(30 * (self.level as u64 - 1)).max(180);
        self.level_started_ms = self.game_ms;
        self.held = 0;
        self.queued = 0;
        self.reschedule();
        self.post(self.kinds.level, &self.level.to_string());
    }

    /// A fresh schedule per level: player moves, guard moves (faster each level), reinforcements.
    fn reschedule(&mut self) {
        let me: *mut c_void = (self as *mut Game).cast();
        unsafe {
            if !self.scheduler.is_null() {
                hw::hw_scheduler_free(self.scheduler);
            }
            let _ = hw::hw_scheduler_create(&mut self.scheduler);
            let _ = hw::hw_scheduler_set_time(self.scheduler, self.game_ms as u64);
            let _ = hw::hw_scheduler_every(self.scheduler, PLAYER_STEP_MS, Some(player_task), me, ptr::null_mut());
            let _ = hw::hw_scheduler_every(self.scheduler, self.guard_step_ms, Some(guard_task), me, ptr::null_mut());
            let _ = hw::hw_scheduler_every(self.scheduler, SPAWN_EVERY_MS, Some(spawn_task), me, ptr::null_mut());
        }
    }

    fn frozen(&self) -> bool {
        self.game_ms < self.frozen_until_ms
    }

    /// Touching a guard ends the run, except during a debug freeze: then the player phases
    /// through guards (standing on one when the freeze ends still counts as caught).
    fn check_caught(&mut self) {
        if self.status == PLAYING && !self.frozen() && self.guards.iter().any(|g| g.pos == self.player) {
            self.post(self.kinds.caught, &format!("{},{}", self.player.0, self.player.1));
            self.status = OVER; // stop moving now; the listener records it too
        }
    }
}

fn manhattan(a: Spot, b: Spot) -> i32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs()
}

fn player_step(g: &mut Game) {
    if g.status != PLAYING || g.next_level {
        return;
    }
    let dir = if g.queued != 0 { g.queued } else { g.held };
    g.queued = 0;
    let (dx, dy) = match dir {
        1 => (0, -1),
        2 => (0, 1),
        3 => (-1, 0),
        4 => (1, 0),
        _ => return,
    };
    let target = (g.player.0 + dx, g.player.1 + dy);
    if !g.walkable(target) {
        return;
    }
    g.player = target;
    if let Some(i) = g.gems.iter().position(|&s| s == target) {
        g.gems.remove(i);
        g.post(g.kinds.gem, &format!("{},{}", target.0, target.1));
    }
    if let Some(i) = g.guns.iter().position(|&s| s == target) {
        g.guns.remove(i);
        g.post(g.kinds.gun, &format!("{},{}", target.0, target.1));
    }
    g.check_caught();
    if g.status == PLAYING && target == g.exit && g.gems.is_empty() {
        g.post(g.kinds.exit, &g.level.to_string());
        g.next_level = true; // the level is rebuilt after the scheduler tick returns
    }
}

fn guard_step(g: &mut Game) {
    if g.status != PLAYING || g.next_level || g.frozen() {
        return;
    }
    for i in 0..g.guards.len() {
        let pos = g.guards[i].pos;
        let chasing = manhattan(pos, g.player) <= CHASE_RANGE;
        let target = if chasing {
            g.player
        } else {
            let waypoint = match g.guards[i].waypoint {
                Some(w) if w != pos => w,
                _ => g.random_floor(),
            };
            g.guards[i].waypoint = Some(waypoint);
            waypoint
        };
        let next = g.step_towards(pos, target);
        let guard = &mut g.guards[i];
        guard.pos = next;
        guard.chasing = chasing;
    }
    g.check_caught();
}

// --------------------------------------------------------------------------- exports
/// Starts a new game on `seed` (the same seed always gives the same mazes).
#[no_mangle]
pub extern "C" fn vr_start(seed: u32, now_ms: f64) {
    unsafe {
        if let Some(old) = game() {
            let old = Box::from_raw(old);
            hw::hw_scheduler_free(old.scheduler);
            hw::hw_cache_free(old.cache);
            hw::hw_event_bus_free(old.bus);
            hw::hw_logger_free(old.log);
            pg::pg_grid_free(old.grid);
            GAME = ptr::null_mut();
        }
        let mut g = Box::new(Game {
            seed: seed.max(1),
            level: 1,
            score: 0,
            status: PLAYING,
            rng: pg::pg_rng::default(),
            grid: ptr::null_mut(),
            path: vec![pg::pg_point::default(); (W * H) as usize],
            tiles: vec![0; (W * H) as usize],
            player: (1, 1),
            exit: (W - 2, H - 2),
            gems: Vec::new(),
            gems_total: 0,
            guns: Vec::new(),
            ammo: 0,
            kills: 0,
            guards: Vec::new(),
            held: 0,
            queued: 0,
            now: now_ms,
            game_ms: 0.0,
            level_started_ms: 0.0,
            guard_step_ms: 400,
            next_level: false,
            frozen_until_ms: 0.0,
            bus: ptr::null_mut(),
            kinds: Kinds::default(),
            scheduler: ptr::null_mut(),
            cache: ptr::null_mut(),
            log: ptr::null_mut(),
            events: Vec::new(),
            state: Vec::new(),
        });
        let _ = pg::pg_grid_create(W, H, WALL, &mut g.grid);
        let _ = hw::hw_cache_create(4096, 256 * 1024, &mut g.cache);
        let _ = hw::hw_logger_create(&mut g.log);
        let _ = hw::hw_logger_add_console_sink(g.log, hw::HW_LOG_INFO, hw::HW_LOG_FORMAT_TEXT, ptr::null_mut());
        let _ = hw::hw_event_bus_create(&mut g.bus);
        let raw: *mut Game = &mut *g;
        let register = |name: &str| {
            let name = cs(name);
            let mut kind = 0;
            let _ = hw::hw_event_bus_register_type(g.bus, name.as_ptr(), &mut kind);
            let _ = hw::hw_event_bus_subscribe(g.bus, kind, 0, Some(on_event), raw.cast(), ptr::null_mut());
            kind
        };
        let kinds = Kinds {
            gem: register("gem"),
            exit: register("exit"),
            caught: register("caught"),
            spawn: register("spawn"),
            level: register("level"),
            gun: register("gun"),
            kill: register("kill"),
        };
        g.kinds = kinds;
        GAME = Box::into_raw(g);
        (*GAME).build_level();
        let _ = hw::hw_event_bus_flush((*GAME).bus, ptr::null_mut());
    }
}

/// Direction keys: 1 up, 2 down, 3 left, 4 right. `pressed` 1 on key down, 0 on key up.
#[no_mangle]
pub extern "C" fn vr_input(dir: i32, pressed: i32) {
    let Some(g) = game() else { return };
    let g = unsafe { &mut *g };
    if pressed != 0 {
        g.held = dir;
        g.queued = dir; // a quick tap still moves one tile
    } else if g.held == dir {
        g.held = 0;
    }
}

/// Advances the game to `now_ms` (the page's clock). Long pauses (a hidden tab) are skipped.
#[no_mangle]
pub extern "C" fn vr_tick(now_ms: f64) {
    let Some(g) = game() else { return };
    unsafe {
        let dt = (now_ms - (*g).now).clamp(0.0, 100.0);
        (*g).now = now_ms;
        if (*g).status != PLAYING {
            return;
        }
        if (*g).frozen() {
            (*g).level_started_ms += dt.min((*g).frozen_until_ms - (*g).game_ms); // the level clock stops too
        }
        (*g).game_ms += dt;
        let _ = hw::hw_scheduler_tick((*g).scheduler, (*g).game_ms as u64, ptr::null_mut());
        let _ = hw::hw_event_bus_flush((*g).bus, ptr::null_mut());
        if (*g).next_level && (*g).status == PLAYING {
            (*g).next_level = false;
            (*g).level += 1;
            (*g).build_level();
            let _ = hw::hw_event_bus_flush((*g).bus, ptr::null_mut());
        }
    }
}

/// The game state as int32 values; layout documented in static/game.js.
#[no_mangle]
pub extern "C" fn vr_state() -> *const i32 {
    let Some(g) = game() else { return ptr::null() };
    let g = unsafe { &mut *g };
    let seconds = ((g.game_ms - g.level_started_ms) / 1000.0) as i32;
    let mut s = vec![
        W,
        H,
        g.status,
        g.level,
        g.score as i32,
        g.gems.len() as i32,
        g.gems_total,
        g.player.0,
        g.player.1,
        g.exit.0,
        g.exit.1,
        i32::from(g.gems.is_empty()),
        g.guards.len() as i32,
        g.gems.len() as i32,
        g.guard_step_ms as i32,
        PLAYER_STEP_MS as i32,
        g.seed as i32,
        seconds,
    ];
    for guard in &g.guards {
        s.extend([guard.pos.0, guard.pos.1, i32::from(guard.chasing)]);
    }
    for gem in &g.gems {
        s.extend([gem.0, gem.1]);
    }
    s.extend([g.ammo, g.guns.len() as i32, g.kills]);
    for gun in &g.guns {
        s.extend([gun.0, gun.1]);
    }
    g.state = s;
    g.state.as_ptr()
}

/// Shoots the guard on tile (gx, gy): it must be in the player's row or column with no wall in
/// between, and the player needs a shot left. A hit removes the guard for the rest of the level
/// and scores KILL_POINTS. Returns 1 on a hit, 0 otherwise (a miss costs nothing).
#[no_mangle]
pub extern "C" fn vr_shoot(gx: i32, gy: i32) -> i32 {
    let Some(g) = game() else { return 0 };
    let g = unsafe { &mut *g };
    if g.status != PLAYING || g.ammo <= 0 {
        return 0;
    }
    let target = (gx, gy);
    let Some(i) = g.guards.iter().position(|guard| guard.pos == target) else { return 0 };
    let (px, py) = g.player;
    if target == g.player || (gx != px && gy != py) {
        return 0;
    }
    let (dx, dy) = ((gx - px).signum(), (gy - py).signum());
    let mut spot = (px + dx, py + dy);
    while spot != target {
        if !g.walkable(spot) {
            return 0;
        }
        spot = (spot.0 + dx, spot.1 + dy);
    }
    g.ammo -= 1;
    g.guards.remove(i);
    g.post(g.kinds.kill, &format!("{gx},{gy}"));
    unsafe {
        let _ = hw::hw_event_bus_flush(g.bus, ptr::null_mut());
    }
    1
}

/// Debug: stops guards, reinforcements and the level clock for `ms` of game time; the player can
/// still move, and can walk through guards. Returns 1 if it started, 0 if a freeze is already running or the game is over.
#[no_mangle]
pub extern "C" fn vr_freeze(ms: f64) -> i32 {
    let Some(g) = game() else { return 0 };
    let g = unsafe { &mut *g };
    if g.status != PLAYING || g.frozen() {
        return 0;
    }
    g.frozen_until_ms = g.game_ms + ms.clamp(0.0, 60_000.0);
    1
}

/// Debug: milliseconds of freeze left (0 when guards are moving).
#[no_mangle]
pub extern "C" fn vr_freeze_left() -> f64 {
    game().map_or(0.0, |g| unsafe { ((*g).frozen_until_ms - (*g).game_ms).max(0.0) })
}

/// Debug: where each guard is heading, one line per guard in vr_state order:
/// "<chasing 0|1> x,y x,y ..." = the A* route from the guard to its target (the player when
/// chasing, else its patrol waypoint). A guard with no waypoint yet gets just its own tile.
#[no_mangle]
pub extern "C" fn vr_guard_paths() -> *const c_char {
    let Some(g) = game() else { return out(String::new()) };
    let g = unsafe { &mut *g };
    let mut lines = Vec::new();
    for i in 0..g.guards.len() {
        let (pos, waypoint) = (g.guards[i].pos, g.guards[i].waypoint);
        let chasing = manhattan(pos, g.player) <= CHASE_RANGE;
        let target = if chasing { Some(g.player) } else { waypoint };
        let mut route = vec![pos];
        if let Some(to) = target {
            let mut length = 0usize;
            let status = unsafe {
                pg::pg_path_find(
                    g.grid,
                    pg::pg_point { x: pos.0, y: pos.1 },
                    pg::pg_point { x: to.0, y: to.1 },
                    ptr::null(),
                    g.path.as_mut_ptr(),
                    g.path.len(),
                    &mut length,
                )
            };
            if status == pg::PG_OK {
                route = g.path[..length].iter().map(|p| (p.x, p.y)).collect();
            }
        }
        let spots: Vec<String> = route.iter().map(|(x, y)| format!("{x},{y}")).collect();
        lines.push(format!("{} {}", u8::from(chasing), spots.join(" ")));
    }
    out(lines.join("
"))
}

/// The maze: W*H bytes, 1 = wall.
#[no_mangle]
pub extern "C" fn vr_tiles() -> *const u8 {
    game().map_or(ptr::null(), |g| unsafe { (*g).tiles.as_ptr() })
}

/// Events since the last call, one per line ("gem 3,4", "exit 2", "caught 5,5", ...).
#[no_mangle]
pub extern "C" fn vr_events() -> *const c_char {
    let Some(g) = game() else { return out(String::new()) };
    let events = std::mem::take(unsafe { &mut (*g).events });
    out(events.join("\n"))
}

unsafe extern "C" fn collect(user_data: *mut c_void, data: *const c_void, size: usize) -> df::df_status {
    (*(user_data as *mut Vec<u8>)).extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), size));
    df::DF_OK
}

/// The JSON body for POST /api/scores, written with Dataforge.
#[no_mangle]
pub extern "C" fn vr_submit_json(token: *const c_char, name: *const c_char) -> *const c_char {
    let Some(g) = game() else { return out(String::new()) };
    let (token, name) = unsafe { (CStr::from_ptr(token).to_bytes(), CStr::from_ptr(name).to_bytes()) };
    let mut body: Vec<u8> = Vec::new();
    unsafe {
        let options = df::df_json_write_options::default();
        let mut w = ptr::null_mut();
        if df::df_json_writer_create(&options, Some(collect), (&mut body as *mut Vec<u8>).cast(), &mut w) != df::DF_OK {
            return out(String::new());
        }
        let _ = df::df_json_writer_begin_object(w);
        for (key, value) in [("token", token), ("name", name)] {
            let _ = df::df_json_writer_key(w, key.as_ptr().cast(), key.len());
            let _ = df::df_json_writer_string(w, value.as_ptr().cast(), value.len());
        }
        for (key, value) in [("score", (*g).score), ("level", i64::from((*g).level))] {
            let _ = df::df_json_writer_key(w, key.as_ptr().cast(), key.len());
            let _ = df::df_json_writer_int64(w, value);
        }
        let _ = df::df_json_writer_end_object(w);
        let _ = df::df_json_writer_finish(w);
        df::df_json_writer_free(w);
    }
    out(String::from_utf8_lossy(&body).into_owned())
}

/// The `seed` query parameter of a page URL, parsed with Packetra; 0 if there is none.
#[no_mangle]
pub extern "C" fn vr_seed_from_url(url: *const c_char) -> u32 {
    let url = unsafe { CStr::from_ptr(url).to_bytes() };
    unsafe {
        let mut parsed = pk::pk_url::default();
        if pk::pk_url_parse(url.as_ptr().cast(), url.len(), &mut parsed) != pk::PK_OK || !parsed.has_query {
            return 0;
        }
        let key = cs("seed");
        let mut value = [0 as c_char; 32];
        let mut written = 0usize;
        if pk::pk_query_get(parsed.query.data, parsed.query.length, key.as_ptr(), value.as_mut_ptr(), value.len(), &mut written) != pk::PK_OK {
            return 0;
        }
        let text = String::from_utf8_lossy(std::slice::from_raw_parts(value.as_ptr().cast::<u8>(), written)).into_owned();
        text.trim().parse().unwrap_or(0)
    }
}

fn main() {
    // Nothing to do at start-up: the page drives the game through the exports above.
}
