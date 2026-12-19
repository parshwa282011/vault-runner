//! Level data for the 3D version (static/3d/): the page draws and simulates the world in
//! JavaScript, and asks this module for each level's layout and for guard routes.
//!
//! A level is a grid of rooms (4x4 tiles of floor each, one tile of wall between them). Rooms are
//! joined by a depth-first walk over the room grid, then extra doors are added so there are loops,
//! and some walls are removed completely so neighbouring rooms flow into each other.
//! Playgrid holds the grid, the seeded random numbers and the A* routes.

use std::ffi::c_char;
use std::ptr;

use playgrid as pg;

use crate::out;

const FLOOR: i32 = 0;
const WALL: i32 = 1;
const ROOM: i32 = 4; // floor tiles per room side
const CELL: i32 = ROOM + 1; // room plus the wall to its right / below

struct World {
    grid: *mut pg::pg_grid,
    rng: pg::pg_rng,
    w: i32,
    h: i32,
    tiles: Vec<u8>,
    path: Vec<pg::pg_point>,
    info: Vec<i32>,
}

static mut WORLD: *mut World = ptr::null_mut(); // the page is single-threaded

fn world() -> Option<&'static mut World> {
    unsafe {
        let w = WORLD;
        (!w.is_null()).then(|| &mut *w)
    }
}

impl World {
    fn rand(&mut self, lo: i32, hi: i32) -> i32 {
        unsafe { pg::pg_rng_range(&mut self.rng, lo, hi) }
    }

    fn set(&mut self, x: i32, y: i32, value: i32) {
        unsafe {
            let _ = pg::pg_grid_set(self.grid, x, y, value);
        }
    }

    fn floor(&self, x: i32, y: i32) -> bool {
        unsafe { pg::pg_grid_get(self.grid, x, y, WALL) == FLOOR }
    }

    /// Opens the wall between room (cx, cy) and its neighbour to the right (`right`) or below.
    /// `wide` removes the whole wall so the two rooms become one space.
    fn open(&mut self, cx: i32, cy: i32, right: bool, wide: bool) {
        let (x0, y0) = (cx * CELL + 1, cy * CELL + 1);
        let span: Vec<i32> = if wide { (0..ROOM).collect() } else { vec![1, 2] };
        for i in span {
            if right {
                self.set(x0 + ROOM, y0 + i, FLOOR);
            } else {
                self.set(x0 + i, y0 + ROOM, FLOOR);
            }
        }
    }

    fn random_floor(&mut self) -> (i32, i32) {
        loop {
            let (x, y) = (self.rand(1, self.w - 2), self.rand(1, self.h - 2));
            if self.floor(x, y) {
                return (x, y);
            }
        }
    }
}

/// Builds level `level` of map `seed`. Returns int32 values:
/// [w, h, spawn x, spawn y, exit x, exit y, gem count, guard count, gems (x, y)..., guards (x, y)...]
/// The tiles (w*h bytes, 1 = wall) come from vr3_tiles().
#[no_mangle]
pub extern "C" fn vr3_build(seed: u32, level: i32) -> *const i32 {
    let level = level.max(1);
    let (cw, ch) = if level >= 3 { (7, 6) } else { (6, 5) };
    let (w, h) = (cw * CELL + 1, ch * CELL + 1);
    unsafe {
        if let Some(old) = world() {
            pg::pg_grid_free(old.grid);
            drop(Box::from_raw(old as *mut World));
            WORLD = ptr::null_mut();
        }
        let mut grid = ptr::null_mut();
        if pg::pg_grid_create(w, h, WALL, &mut grid) != pg::PG_OK {
            return ptr::null();
        }
        let mut wd = Box::new(World {
            grid,
            rng: pg::pg_rng::default(),
            w,
            h,
            tiles: vec![1; (w * h) as usize],
            path: vec![pg::pg_point::default(); (w * h) as usize],
            info: Vec::new(),
        });
        pg::pg_rng_seed(&mut wd.rng, u64::from(seed.max(1)) * 1000 + level as u64 + 500);
        // Rooms.
        for cy in 0..ch {
            for cx in 0..cw {
                for y in 0..ROOM {
                    for x in 0..ROOM {
                        wd.set(cx * CELL + 1 + x, cy * CELL + 1 + y, FLOOR);
                    }
                }
            }
        }
        // Join every room: depth-first walk over the room grid.
        let mut seen = vec![false; (cw * ch) as usize];
        let mut stack = vec![(0, 0)];
        seen[0] = true;
        while let Some(&(cx, cy)) = stack.last() {
            let mut options = Vec::new();
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (cx + dx, cy + dy);
                if nx >= 0 && ny >= 0 && nx < cw && ny < ch && !seen[(ny * cw + nx) as usize] {
                    options.push((dx, dy));
                }
            }
            if options.is_empty() {
                stack.pop();
                continue;
            }
            let (dx, dy) = options[wd.rand(0, options.len() as i32 - 1) as usize];
            let (nx, ny) = (cx + dx, cy + dy);
            let wide = wd.rand(0, 99) < 22;
            // open() works on the room to the left / above of the shared wall
            wd.open(cx.min(nx), cy.min(ny), dx != 0, wide);
            seen[(ny * cw + nx) as usize] = true;
            stack.push((nx, ny));
        }
        // Extra doors, so there is always another way round.
        for cy in 0..ch {
            for cx in 0..cw {
                if cx + 1 < cw && wd.rand(0, 99) < 30 {
                    let wide = wd.rand(0, 99) < 15;
                    wd.open(cx, cy, true, wide);
                }
                if cy + 1 < ch && wd.rand(0, 99) < 30 {
                    let wide = wd.rand(0, 99) < 15;
                    wd.open(cx, cy, false, wide);
                }
            }
        }
        // A pillar in some rooms, for cover (on an inner corner tile, so the room stays open).
        for cy in 0..ch {
            for cx in 0..cw {
                if (cx, cy) != (0, 0) && wd.rand(0, 99) < 30 {
                    let (px, py) = (cx * CELL + 1 + wd.rand(1, 2), cy * CELL + 1 + wd.rand(1, 2));
                    wd.set(px, py, WALL);
                }
            }
        }
        let spawn = (2, 2);
        // Exit: the floor tile farthest from the spawn by walking distance.
        let mut dist = vec![-1i32; (w * h) as usize];
        let mut queue = std::collections::VecDeque::from([spawn]);
        dist[(spawn.1 * w + spawn.0) as usize] = 0;
        let mut exit = spawn;
        while let Some((x, y)) = queue.pop_front() {
            let d = dist[(y * w + x) as usize];
            if d > dist[(exit.1 * w + exit.0) as usize] {
                exit = (x, y);
            }
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if wd.floor(nx, ny) && dist[(ny * w + nx) as usize] < 0 {
                    dist[(ny * w + nx) as usize] = d + 1;
                    queue.push_back((nx, ny));
                }
            }
        }
        let reachable = |x: i32, y: i32| dist[(y * w + x) as usize] >= 0;
        let far = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() + (a.1 - b.1).abs();
        let mut gems: Vec<(i32, i32)> = Vec::new();
        while (gems.len() as i32) < 5 + level {
            let s = wd.random_floor();
            if reachable(s.0, s.1) && far(s, spawn) >= 6 && s != exit && !gems.contains(&s) {
                gems.push(s);
            }
        }
        let mut guards: Vec<(i32, i32)> = Vec::new();
        let mut tries = 0;
        while (guards.len() as i32) < (1 + level).min(8) {
            tries += 1;
            let s = wd.random_floor();
            let min = if tries < 2000 { 14 } else { 8 };
            if reachable(s.0, s.1) && far(s, spawn) >= min && !guards.contains(&s) {
                guards.push(s);
            }
        }
        for y in 0..h {
            for x in 0..w {
                wd.tiles[(y * w + x) as usize] = u8::from(!wd.floor(x, y));
            }
        }
        let mut info = vec![w, h, spawn.0, spawn.1, exit.0, exit.1, gems.len() as i32, guards.len() as i32];
        for (x, y) in gems.iter().chain(guards.iter()) {
            info.extend([*x, *y]);
        }
        wd.info = info;
        WORLD = Box::into_raw(wd);
        (*WORLD).info.as_ptr()
    }
}

/// The current 3D level's tiles: w*h bytes, 1 = wall.
#[no_mangle]
pub extern "C" fn vr3_tiles() -> *const u8 {
    world().map_or(ptr::null(), |w| w.tiles.as_ptr())
}

/// A* route on the current 3D level: "x,y x,y ..." from (fx, fy) to (tx, ty), both included;
/// empty if there is none.
#[no_mangle]
pub extern "C" fn vr3_path(fx: i32, fy: i32, tx: i32, ty: i32) -> *const c_char {
    let Some(w) = world() else { return out(String::new()) };
    let mut length = 0usize;
    let status = unsafe {
        pg::pg_path_find(w.grid, pg::pg_point { x: fx, y: fy }, pg::pg_point { x: tx, y: ty }, ptr::null(), w.path.as_mut_ptr(), w.path.len(), &mut length)
    };
    if status != pg::PG_OK {
        return out(String::new());
    }
    let spots: Vec<String> = w.path[..length].iter().map(|p| format!("{},{}", p.x, p.y)).collect();
    out(spots.join(" "))
}
