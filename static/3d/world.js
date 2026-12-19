// The level: tiles from the wasm module turned into walls, floor, ceiling, lamps, gems and the exit,
// plus the geometry questions the rest of the game asks (walls, line of sight, collisions).
import * as THREE from "./vendor/three.module.js";

export const T = 2.6;       // metres per tile
export const WALL_H = 3.2;  // wall height

// ------------------------------------------------------------------ textures drawn in code
function noiseCanvas(size, base, spread, draw) {
  const c = document.createElement("canvas");
  c.width = c.height = size;
  const g = c.getContext("2d");
  const img = g.createImageData(size, size);
  for (let i = 0; i < size * size; i++) {
    const n = base + (Math.random() - 0.5) * spread;
    img.data[i * 4] = n; img.data[i * 4 + 1] = n * 0.98; img.data[i * 4 + 2] = n * 0.95; img.data[i * 4 + 3] = 255;
  }
  g.putImageData(img, 0, 0);
  if (draw) draw(g, size);
  return c;
}

function texture(canvas, repeatX = 1, repeatY = 1) {
  const t = new THREE.CanvasTexture(canvas);
  t.colorSpace = THREE.SRGBColorSpace;
  t.wrapS = t.wrapT = THREE.RepeatWrapping;
  t.repeat.set(repeatX, repeatY);
  t.anisotropy = 4;
  return t;
}

function stains(g, size, count, color) {
  for (let i = 0; i < count; i++) {
    const x = Math.random() * size, y = Math.random() * size, r = 8 + Math.random() * size * 0.25;
    const grad = g.createRadialGradient(x, y, 0, x, y, r);
    grad.addColorStop(0, color); grad.addColorStop(1, "rgba(0,0,0,0)");
    g.fillStyle = grad; g.fillRect(x - r, y - r, r * 2, r * 2);
  }
}

function concreteWall() {
  return noiseCanvas(256, 92, 34, (g, s) => {
    stains(g, s, 14, "rgba(20,18,15,0.35)");
    // drips running down from the top
    for (let i = 0; i < 10; i++) {
      const x = Math.random() * s, len = 40 + Math.random() * 140;
      const grad = g.createLinearGradient(0, 0, 0, len);
      grad.addColorStop(0, "rgba(30,22,16,0.55)"); grad.addColorStop(1, "rgba(30,22,16,0)");
      g.fillStyle = grad; g.fillRect(x, 0, 2 + Math.random() * 4, len);
    }
    // cracks
    g.strokeStyle = "rgba(15,15,15,0.6)"; g.lineWidth = 1;
    for (let i = 0; i < 5; i++) {
      let x = Math.random() * s, y = Math.random() * s;
      g.beginPath(); g.moveTo(x, y);
      for (let k = 0; k < 8; k++) { x += (Math.random() - 0.5) * 24; y += Math.random() * 18; g.lineTo(x, y); }
      g.stroke();
    }
    // panel seam and a rusty baseboard
    g.fillStyle = "rgba(0,0,0,0.35)"; g.fillRect(0, s * 0.5, s, 2);
    g.fillStyle = "rgba(60,32,18,0.7)"; g.fillRect(0, s - 18, s, 18);
  });
}

function floorTiles() {
  return noiseCanvas(256, 70, 26, (g, s) => {
    g.strokeStyle = "rgba(0,0,0,0.55)"; g.lineWidth = 3;
    for (let i = 0; i <= 4; i++) {
      g.beginPath(); g.moveTo(i * s / 4, 0); g.lineTo(i * s / 4, s); g.stroke();
      g.beginPath(); g.moveTo(0, i * s / 4); g.lineTo(s, i * s / 4); g.stroke();
    }
    stains(g, s, 10, "rgba(25,15,10,0.45)");
    stains(g, s, 2, "rgba(70,5,5,0.35)"); // something dark spilled here once
  });
}

function ceilingPanels() {
  return noiseCanvas(128, 40, 16, (g, s) => {
    g.strokeStyle = "rgba(0,0,0,0.6)"; g.lineWidth = 2;
    g.strokeRect(1, 1, s - 2, s - 2);
    stains(g, s, 4, "rgba(10,10,10,0.5)");
  });
}

function glowSprite(color, size = 64) {
  const c = document.createElement("canvas");
  c.width = c.height = size;
  const g = c.getContext("2d");
  const grad = g.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  grad.addColorStop(0, color); grad.addColorStop(0.35, color.replace(/[\d.]+\)$/, "0.35)")); grad.addColorStop(1, "rgba(0,0,0,0)");
  g.fillStyle = grad; g.fillRect(0, 0, size, size);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}
export { glowSprite };

// A small studio of bright panels, blurred into an environment map: gives the gems their glints.
let envMap = null;
function gemEnvironment(renderer) {
  if (envMap) return envMap;
  const scene = new THREE.Scene();
  const mat = c => new THREE.MeshBasicMaterial({ color: c, side: THREE.BackSide });
  scene.add(new THREE.Mesh(new THREE.BoxGeometry(10, 10, 10), mat(0x050505)));
  const panel = (c, x, y, z, s) => { const m = new THREE.Mesh(new THREE.PlaneGeometry(s, s), new THREE.MeshBasicMaterial({ color: c, side: THREE.DoubleSide })); m.position.set(x, y, z); m.lookAt(0, 0, 0); scene.add(m); };
  panel(0xffffff, 0, 4.5, 0, 4); panel(0xfff1d6, 4.5, 1, 1, 2.5); panel(0xd6e8ff, -4.5, 2, -1, 2.5); panel(0xffffff, 1, -1, 4.5, 1.5);
  const pmrem = new THREE.PMREMGenerator(renderer);
  envMap = pmrem.fromScene(scene, 0.02).texture;
  pmrem.dispose();
  return envMap;
}

const GEM_COLORS = [0x18c77a, 0x2f6bff, 0xe0183a, 0x9b4dff, 0xffb21a, 0x3fe6ff];

// ------------------------------------------------------------------ the world
export class World {
  constructor(info, tiles) {
    Object.assign(this, info);
    this.tiles = tiles;
  }

  wall(tx, ty) {
    return tx < 0 || ty < 0 || tx >= this.w || ty >= this.h || this.tiles[ty * this.w + tx] === 1;
  }

  tileOf(x, z) { return [Math.floor(x / T), Math.floor(z / T)]; }
  center(tx, ty) { return new THREE.Vector3((tx + 0.5) * T, 0, (ty + 0.5) * T); }

  /** Distance along the (unit) direction (dx, dz) to the first wall, at most `max`. */
  castRay(ox, oz, dx, dz, max) {
    const x = ox / T, z = oz / T;
    let tx = Math.floor(x), tz = Math.floor(z);
    const stepX = dx > 0 ? 1 : -1, stepZ = dz > 0 ? 1 : -1;
    const deltaX = dx !== 0 ? Math.abs(1 / dx) : Infinity, deltaZ = dz !== 0 ? Math.abs(1 / dz) : Infinity;
    let maxX = dx !== 0 ? (dx > 0 ? tx + 1 - x : x - tx) * deltaX : Infinity;
    let maxZ = dz !== 0 ? (dz > 0 ? tz + 1 - z : z - tz) * deltaZ : Infinity;
    const limit = max / T;
    let t = 0;
    while (t <= limit) {
      if (maxX < maxZ) { tx += stepX; t = maxX; maxX += deltaX; } else { tz += stepZ; t = maxZ; maxZ += deltaZ; }
      if (this.wall(tx, tz)) return Math.min(t * T, max);
    }
    return max;
  }

  lineOfSight(ax, az, bx, bz) {
    const dx = bx - ax, dz = bz - az, d = Math.hypot(dx, dz);
    if (d < 0.01) return true;
    return this.castRay(ax, az, dx / d, dz / d, d) >= d - 0.01;
  }

  /** Pushes a circle (x, z, radius r) out of any wall it overlaps; changes `pos` in place. */
  collide(pos, r) {
    for (let pass = 0; pass < 2; pass++) {
      const [cx, cz] = this.tileOf(pos.x, pos.z);
      for (let ty = cz - 1; ty <= cz + 1; ty++) {
        for (let tx = cx - 1; tx <= cx + 1; tx++) {
          if (!this.wall(tx, ty)) continue;
          const nx = Math.max(tx * T, Math.min(pos.x, (tx + 1) * T));
          const nz = Math.max(ty * T, Math.min(pos.z, (ty + 1) * T));
          let dx = pos.x - nx, dz = pos.z - nz;
          const d2 = dx * dx + dz * dz;
          if (d2 >= r * r) continue;
          if (d2 < 1e-8) { dx = pos.x - (tx + 0.5) * T; dz = pos.z - (ty + 0.5) * T; }
          const d = Math.hypot(dx, dz) || 1;
          const push = d2 < 1e-8 ? r : r - d;
          pos.x += dx / d * push; pos.z += dz / d * push;
        }
      }
    }
  }

  randomFloor(minFrom, minDist = 0) {
    for (let i = 0; i < 400; i++) {
      const tx = 1 + Math.floor(Math.random() * (this.w - 2)), ty = 1 + Math.floor(Math.random() * (this.h - 2));
      if (this.wall(tx, ty)) continue;
      if (minFrom && Math.abs(tx - minFrom[0]) + Math.abs(ty - minFrom[1]) < minDist) continue;
      return [tx, ty];
    }
    return [this.spawn[0], this.spawn[1]];
  }

  // ---------------------------------------------------------------- meshes
  build(renderer, quality) {
    const group = new THREE.Group();
    const { w, h } = this;
    const wallMat = new THREE.MeshStandardMaterial({ map: texture(concreteWall()), roughness: 0.95, metalness: 0.02 });
    const floorMat = new THREE.MeshStandardMaterial({ map: texture(floorTiles(), w, h), roughness: 0.85, metalness: 0.05 });
    const ceilMat = new THREE.MeshStandardMaterial({ map: texture(ceilingPanels(), w, h), roughness: 1 });

    const floor = new THREE.Mesh(new THREE.PlaneGeometry(w * T, h * T), floorMat);
    floor.rotation.x = -Math.PI / 2;
    floor.position.set(w * T / 2, 0, h * T / 2);
    floor.receiveShadow = true;
    group.add(floor);
    const ceil = new THREE.Mesh(new THREE.PlaneGeometry(w * T, h * T), ceilMat);
    ceil.rotation.x = Math.PI / 2;
    ceil.position.set(w * T / 2, WALL_H, h * T / 2);
    group.add(ceil);

    // Only walls that touch floor are ever seen.
    const visible = [];
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
      if (!this.wall(x, y)) continue;
      let open = false;
      for (let dy = -1; dy <= 1 && !open; dy++) for (let dx = -1; dx <= 1; dx++) {
        const nx = x + dx, ny = y + dy;
        if (nx >= 0 && ny >= 0 && nx < w && ny < h && !this.wall(nx, ny)) { open = true; break; }
      }
      if (open) visible.push([x, y]);
    }
    const walls = new THREE.InstancedMesh(new THREE.BoxGeometry(T, WALL_H, T), wallMat, visible.length);
    const m = new THREE.Matrix4();
    visible.forEach(([x, y], i) => { m.makeTranslation((x + 0.5) * T, WALL_H / 2, (y + 0.5) * T); walls.setMatrixAt(i, m); });
    walls.castShadow = quality.shadows;
    walls.receiveShadow = quality.shadows;
    group.add(walls);

    // Ceiling lamps in some rooms; a few flicker. Room centres are every 5 tiles.
    this.lamps = [];
    const rooms = [];
    for (let y = 3; y < h; y += 5) for (let x = 3; x < w; x += 5) if (!this.wall(x, y)) rooms.push([x, y]);
    rooms.sort(() => Math.random() - 0.5);
    const lampCount = Math.min(quality.lamps, rooms.length);
    for (let i = 0; i < lampCount; i++) {
      const [x, y] = rooms[i];
      const p = this.center(x, y);
      const fixture = new THREE.Mesh(new THREE.BoxGeometry(1.1, 0.06, 0.25), new THREE.MeshBasicMaterial({ color: 0xffe2b0 }));
      fixture.position.set(p.x, WALL_H - 0.04, p.z);
      const light = new THREE.PointLight(0xffc98a, 9, 11, 2);
      light.position.set(p.x, WALL_H - 0.3, p.z);
      group.add(fixture, light);
      this.lamps.push({ light, fixture, base: 6 + Math.random() * 5, flicker: Math.random() < 0.6, t: Math.random() * 10 });
    }

    // Exit lift: a steel frame with a light that turns from red (locked) to green (open).
    const exitP = this.center(this.exit[0], this.exit[1]);
    const steel = new THREE.MeshStandardMaterial({ color: 0x3a3d44, roughness: 0.4, metalness: 0.8 });
    const exitGroup = new THREE.Group();
    const post = (x) => { const b = new THREE.Mesh(new THREE.BoxGeometry(0.15, 2.6, 0.15), steel); b.position.set(x, 1.3, 0); exitGroup.add(b); };
    post(-0.8); post(0.8);
    const top = new THREE.Mesh(new THREE.BoxGeometry(1.75, 0.15, 0.15), steel); top.position.y = 2.6; exitGroup.add(top);
    const portal = new THREE.Mesh(new THREE.PlaneGeometry(1.45, 2.5), new THREE.MeshBasicMaterial({ color: 0xff2020, transparent: true, opacity: 0.25, side: THREE.DoubleSide }));
    portal.position.y = 1.25; exitGroup.add(portal);
    const pad = new THREE.Mesh(new THREE.CircleGeometry(1.0, 32), new THREE.MeshBasicMaterial({ color: 0xff2020, transparent: true, opacity: 0.35 }));
    pad.rotation.x = -Math.PI / 2; pad.position.y = 0.01; exitGroup.add(pad);
    const exitLight = new THREE.PointLight(0xff2020, 4, 7, 2); exitLight.position.y = 2.2; exitGroup.add(exitLight);
    exitGroup.position.copy(exitP);
    group.add(exitGroup);
    this.exitParts = { portal, pad, light: exitLight };

    // Gems: faceted crystals with glints, a glow and a few sparkles.
    const env = gemEnvironment(renderer);
    const gemGeo = new THREE.OctahedronGeometry(0.2, 0);
    gemGeo.scale(1, 1.45, 1);
    this.gems = this.gemSpots.map(([x, y], i) => {
      const color = GEM_COLORS[i % GEM_COLORS.length];
      const mat = new THREE.MeshPhysicalMaterial({
        color, metalness: 0, roughness: 0.04, clearcoat: 1, clearcoatRoughness: 0.02, iridescence: 0.5,
        envMap: env, envMapIntensity: 3, emissive: color, emissiveIntensity: 0.45, flatShading: true, ior: 2.4,
        specularIntensity: 1, sheen: 0.3,
      });
      const mesh = new THREE.Mesh(gemGeo, mat);
      const core = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowSprite(`rgba(${(color >> 16) & 255},${(color >> 8) & 255},${color & 255},1)`), blending: THREE.AdditiveBlending, depthWrite: false, transparent: true }));
      core.scale.set(1.3, 1.3, 1);
      const sparkGeo = new THREE.BufferGeometry();
      const pts = new Float32Array(18);
      for (let k = 0; k < 18; k++) pts[k] = (Math.random() - 0.5) * (k % 3 === 1 ? 0.9 : 0.7);
      sparkGeo.setAttribute("position", new THREE.BufferAttribute(pts, 3));
      const sparks = new THREE.Points(sparkGeo, new THREE.PointsMaterial({ color: 0xffffff, size: 0.05, transparent: true, opacity: 0.8, blending: THREE.AdditiveBlending, depthWrite: false }));
      const holder = new THREE.Group();
      holder.add(mesh, core, sparks);
      const p = this.center(x, y);
      holder.position.set(p.x, 1.05, p.z);
      group.add(holder);
      return { tile: [x, y], holder, mesh, sparks, phase: Math.random() * 6, taken: false };
    });
    return group;
  }

  update(dt, now, open) {
    for (const l of this.lamps) {
      l.t += dt;
      let k = 1;
      if (l.flicker) {
        const n = Math.sin(l.t * 23) * Math.sin(l.t * 7.3) + Math.sin(l.t * 1.3);
        k = n > 1.2 ? 0.05 : (Math.random() < 0.02 ? 0.2 : 1);
      }
      l.light.intensity = l.base * k;
      l.fixture.material.color.setScalar(0.25 + 0.75 * k);
    }
    for (const g of this.gems) {
      if (g.taken) continue;
      g.mesh.rotation.y += dt * 0.9;
      g.holder.position.y = 1.05 + Math.sin(now * 0.002 + g.phase) * 0.08;
      g.sparks.material.opacity = 0.4 + 0.5 * Math.abs(Math.sin(now * 0.005 + g.phase));
      g.sparks.rotation.y -= dt * 0.6;
    }
    const color = open ? 0x2dff7a : 0xff2020;
    const e = this.exitParts;
    e.portal.material.color.setHex(color); e.pad.material.color.setHex(color); e.light.color.setHex(color);
    e.portal.material.opacity = open ? 0.35 + 0.2 * Math.sin(now * 0.006) : 0.18;
  }
}
