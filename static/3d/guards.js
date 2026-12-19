// Guards: tall shadow figures that patrol, notice you (sight, or the sound of running) and chase
// along routes from the wasm module (Playgrid A*). No new guards arrive during a level.
import * as THREE from "./vendor/three.module.js";
import { T, glowSprite } from "./world.js";

const SIGHT = 8 * T;         // how far they can see you (with a clear line)
const HEARING = 5 * T;       // how far they hear you running
const CATCH = 0.75;          // metres: touching distance
const GIVE_UP_S = 4;         // seconds without seeing you before they go back to patrolling

const bodyMat = new THREE.MeshStandardMaterial({ color: 0x0a0a0d, roughness: 0.95, metalness: 0 });
const clothMat = new THREE.MeshStandardMaterial({ color: 0x08080a, roughness: 1, side: THREE.DoubleSide, transparent: true, opacity: 0.92 });
let eyeGlow = null;

function makeFigure() {
  eyeGlow = eyeGlow || glowSprite("rgba(255,40,30,1)");
  const g = new THREE.Group();
  const cloak = new THREE.Mesh(new THREE.ConeGeometry(0.5, 1.7, 9, 1, true), clothMat);
  cloak.position.y = 0.85;
  const torso = new THREE.Mesh(new THREE.CapsuleGeometry(0.24, 0.7, 4, 10), bodyMat);
  torso.position.y = 1.45;
  const head = new THREE.Mesh(new THREE.SphereGeometry(0.2, 16, 12), bodyMat);
  head.scale.set(0.9, 1.15, 0.95);
  head.position.y = 2.08;
  const arm = (side) => {
    const a = new THREE.Mesh(new THREE.CylinderGeometry(0.05, 0.035, 1.15, 6), bodyMat);
    a.position.set(side * 0.33, 1.25, 0.08);
    a.rotation.z = side * 0.12;
    a.rotation.x = -0.25;
    return a;
  };
  const left = arm(-1), right = arm(1);
  const eyes = new THREE.Group();
  for (const side of [-1, 1]) {
    const eye = new THREE.Mesh(new THREE.SphereGeometry(0.03, 8, 6), new THREE.MeshBasicMaterial({ color: 0xff3020 }));
    eye.position.set(side * 0.075, 2.12, 0.17);
    const glow = new THREE.Sprite(new THREE.SpriteMaterial({ map: eyeGlow, blending: THREE.AdditiveBlending, depthWrite: false, transparent: true }));
    glow.position.copy(eye.position);
    glow.scale.set(0.35, 0.35, 1);
    eyes.add(eye, glow);
  }
  g.add(cloak, torso, head, left, right, eyes);
  for (const m of [cloak, torso, head, left, right]) m.castShadow = true;
  return { group: g, eyes, left, right };
}

export class Guards {
  constructor(world, scene, level, wasm) {
    this.world = world;
    this.wasm = wasm;
    this.level = level;
    this.list = world.guardSpots.map(([x, y]) => {
      const fig = makeFigure();
      const p = world.center(x, y);
      fig.group.position.copy(p);
      scene.add(fig.group);
      return { ...fig, pos: p.clone(), path: [], repath: 0, state: "patrol", lastSeen: 0, alive: true, dying: 0,
               phase: Math.random() * 6, yaw: Math.random() * 6, spotted: false };
    });
    this.patrolSpeed = 1.4;
    this.chaseSpeed = Math.min(5.0, 3.0 + 0.3 * (level - 1)); // player walks at 3.4 m/s, runs at 5.6
  }

  alive() { return this.list.filter(g => g.alive); }

  route(g, to) {
    const [fx, fy] = this.world.tileOf(g.pos.x, g.pos.z);
    const M = this.wasm;
    const text = M.UTF8ToString(M._vr3_path(fx, fy, to[0], to[1]));
    g.path = text ? text.split(" ").slice(1).map(s => s.split(",").map(Number)) : [];
  }

  /** Returns "caught" when a guard reaches the player, "spotted" when one starts chasing, else null. */
  update(dt, now, player) {
    let result = null;
    const pt = this.world.tileOf(player.pos.x, player.pos.z);
    for (const g of this.list) {
      if (!g.alive) {
        if (g.dying < 1) {
          g.dying = Math.min(1, g.dying + dt * 1.2);
          g.group.rotation.x = -g.dying * 1.4;
          g.group.position.y = -g.dying * 0.6;
          if (g.dying >= 1) g.group.visible = false;
        }
        continue;
      }
      const dx = player.pos.x - g.pos.x, dz = player.pos.z - g.pos.z, dist = Math.hypot(dx, dz);
      const sees = dist < SIGHT && this.world.lineOfSight(g.pos.x, g.pos.z, player.pos.x, player.pos.z);
      const hears = player.running && dist < HEARING;
      if (sees || hears || dist < 2.2) {
        if (g.state !== "chase") { g.repath = 0; if (!g.spotted) { result = result || "spotted"; g.spotted = true; } }
        g.state = "chase";
        g.lastSeen = now;
      } else if (g.state === "chase" && now - g.lastSeen > GIVE_UP_S * 1000) {
        g.state = "patrol";
        g.spotted = false;
        g.path = [];
      }

      g.repath -= dt;
      if (g.state === "chase") {
        if (g.repath <= 0) { this.route(g, pt); g.repath = 0.4; }
      } else if (!g.path.length || g.repath < -12) {
        this.route(g, this.world.randomFloor());
        g.repath = 0;
      }

      // Steer: straight at the player when close and in sight, else along the route.
      let tx, tz;
      if (g.state === "chase" && sees && dist < 2.5 * T) { tx = player.pos.x; tz = player.pos.z; }
      else if (g.path.length) {
        const c = this.world.center(g.path[0][0], g.path[0][1]);
        tx = c.x; tz = c.z;
        if (Math.hypot(tx - g.pos.x, tz - g.pos.z) < 0.25) g.path.shift();
      }
      const speed = g.state === "chase" ? this.chaseSpeed : this.patrolSpeed;
      if (tx !== undefined) {
        const mx = tx - g.pos.x, mz = tz - g.pos.z, md = Math.hypot(mx, mz);
        if (md > 0.01) {
          const step = Math.min(md, speed * dt);
          g.pos.x += mx / md * step; g.pos.z += mz / md * step;
          const want = Math.atan2(mx, mz);
          let diff = want - g.yaw;
          diff = Math.atan2(Math.sin(diff), Math.cos(diff));
          g.yaw += diff * Math.min(1, dt * 8);
        }
      }
      this.world.collide(g.pos, 0.3);
      // Animate: a slow sway, arms reaching when chasing, eyes flare.
      const t = now * 0.001 + g.phase;
      g.group.position.set(g.pos.x, Math.abs(Math.sin(t * (g.state === "chase" ? 9 : 4))) * 0.05, g.pos.z);
      g.group.rotation.y = g.yaw;
      g.group.rotation.z = Math.sin(t * 2) * 0.04;
      const reach = g.state === "chase" ? -1.2 : -0.25;
      g.left.rotation.x += (reach + Math.sin(t * 9) * 0.2 - g.left.rotation.x) * Math.min(1, dt * 6);
      g.right.rotation.x += (reach - Math.sin(t * 9) * 0.2 - g.right.rotation.x) * Math.min(1, dt * 6);
      const flare = g.state === "chase" ? 1.6 + Math.sin(t * 20) * 0.2 : 0.8;
      g.eyes.children.forEach(c => { if (c.isSprite) c.scale.setScalar(0.35 * flare); });

      if (dist < CATCH) return "caught";
    }
    return result;
  }

  /** The closest living guard hit by a ray (origin o, unit direction d), within `max` metres. */
  hit(o, d, max) {
    let best = null;
    for (const g of this.list) {
      if (!g.alive) continue;
      // Ray against a vertical cylinder (radius 0.42, from the floor to 2.3 m).
      const ox = o.x - g.pos.x, oz = o.z - g.pos.z;
      const a = d.x * d.x + d.z * d.z, b = 2 * (ox * d.x + oz * d.z), c = ox * ox + oz * oz - 0.42 * 0.42;
      const disc = b * b - 4 * a * c;
      if (a < 1e-9 || disc < 0) continue;
      const t = (-b - Math.sqrt(disc)) / (2 * a);
      if (t < 0 || t > max) continue;
      const y = o.y + d.y * t;
      if (y < 0 || y > 2.3) continue;
      if (!best || t < best.t) best = { guard: g, t };
    }
    return best;
  }

  kill(g) {
    g.alive = false;
    g.dying = 0;
  }

  nearest(pos) {
    let d = Infinity;
    for (const g of this.list) if (g.alive) d = Math.min(d, Math.hypot(g.pos.x - pos.x, g.pos.z - pos.z));
    return d;
  }

  dispose(scene) { for (const g of this.list) scene.remove(g.group); }
}
