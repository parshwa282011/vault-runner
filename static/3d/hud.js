// Heads-up display: numbers, ammo, stamina, the minimap and on-screen markers for gems and guards.
import * as THREE from "./vendor/three.module.js";
import { T } from "./world.js";

const $ = id => document.getElementById(id);

export class Hud {
  constructor() {
    this.map = $("minimap");
    this.mapCtx = this.map.getContext("2d");
    this.markers = $("markers");
    this.pool = [];
    this.msgTimer = 0;
    this.v = new THREE.Vector3();
  }

  newLevel(world) {
    // Draw the walls once; each frame only the moving parts are drawn on top.
    const s = 380, scale = s / Math.max(world.w, world.h);
    this.scale = scale;
    this.offX = (s - world.w * scale) / 2;
    this.offY = (s - world.h * scale) / 2;
    const c = document.createElement("canvas");
    c.width = c.height = s;
    const g = c.getContext("2d");
    for (let y = 0; y < world.h; y++) for (let x = 0; x < world.w; x++) {
      g.fillStyle = world.wall(x, y) ? "#2b2d36" : "#0b0c10";
      g.fillRect(this.offX + x * scale, this.offY + y * scale, scale + 0.5, scale + 0.5);
    }
    this.base = c;
  }

  message(text, seconds = 2.5) {
    $("msg").textContent = text;
    $("msg").classList.add("show");
    this.msgTimer = seconds;
  }

  marker(i) {
    while (this.pool.length <= i) {
      const el = document.createElement("div");
      el.innerHTML = "<i></i><span></span>";
      this.markers.appendChild(el);
      this.pool.push(el);
    }
    return this.pool[i];
  }

  update(dt, game) {
    const { world, player, guards, camera } = game;
    $("level").textContent = game.level;
    $("score").textContent = game.score;
    $("gems").textContent = `${game.gemsTaken}/${world.gems.length}`;
    $("time").textContent = Math.floor(game.levelTime);
    if (this.msgTimer > 0 && (this.msgTimer -= dt) <= 0) $("msg").classList.remove("show");

    const pips = $("pips");
    if (pips.childElementCount !== game.maxAmmo) pips.innerHTML = "<div class='pip'></div>".repeat(game.maxAmmo);
    [...pips.children].forEach((p, i) => p.classList.toggle("empty", i >= game.ammo));
    $("reload").style.width = game.ammo >= game.maxAmmo ? "100%" : `${(game.reloadT / game.reloadEvery) * 100}%`;
    $("ammoText").textContent = game.ammo >= game.maxAmmo ? "loaded" : `next round in ${Math.ceil(game.reloadEvery - game.reloadT)} s`;
    $("stamina").style.width = `${player.stamina}%`;

    // Minimap: north up, everything visible.
    const g = this.mapCtx, sc = this.scale, ox = this.offX, oy = this.offY;
    const px = (x) => ox + x / T * sc, py = (z) => oy + z / T * sc;
    g.clearRect(0, 0, 380, 380);
    g.drawImage(this.base, 0, 0);
    const [ex, ey] = world.exit;
    g.fillStyle = game.exitOpen ? "#2dff7a" : "#7a2020";
    g.fillRect(ox + ex * sc, oy + ey * sc, sc, sc);
    g.fillStyle = "#f5c542";
    for (const gem of world.gems) if (!gem.taken) {
      const cx = ox + (gem.tile[0] + 0.5) * sc, cy = oy + (gem.tile[1] + 0.5) * sc, r = Math.max(3, sc * 0.35);
      g.beginPath(); g.moveTo(cx, cy - r); g.lineTo(cx + r, cy); g.lineTo(cx, cy + r); g.lineTo(cx - r, cy); g.fill();
    }
    for (const gd of guards.list) if (gd.alive) {
      g.fillStyle = gd.state === "chase" ? "#ff3b3b" : "#a33";
      g.beginPath(); g.arc(px(gd.pos.x), py(gd.pos.z), Math.max(3, sc * 0.4), 0, Math.PI * 2); g.fill();
    }
    // player arrow (yaw 0 looks towards -z, i.e. up on the map)
    const ax = px(player.pos.x), ay = py(player.pos.z), r = Math.max(5, sc * 0.6);
    g.save(); g.translate(ax, ay); g.rotate(-player.yaw);
    g.fillStyle = "#4fd8e8";
    g.beginPath(); g.moveTo(0, -r); g.lineTo(r * 0.7, r * 0.8); g.lineTo(0, r * 0.4); g.lineTo(-r * 0.7, r * 0.8); g.closePath(); g.fill();
    g.restore();

    // Markers over gems, guards and the open exit; things off screen stick to the edge.
    const W = innerWidth, H = innerHeight, pad = 28;
    const items = [];
    for (const gem of world.gems) if (!gem.taken) items.push(["gem", gem.holder.position, 0.4]);
    for (const gd of guards.list) if (gd.alive) items.push(["guard", gd.pos, 2.5]);
    if (game.exitOpen) items.push(["exit", world.center(ex, ey), 2.8]);
    items.forEach(([kind, pos, lift], i) => {
      const el = this.marker(i);
      const v = this.v.set(pos.x, (pos.y || 0) + lift, pos.z);
      const dist = Math.hypot(pos.x - player.pos.x, pos.z - player.pos.z);
      v.project(camera);
      let x = (v.x + 1) / 2 * W, y = (1 - v.y) / 2 * H;
      const behind = v.z > 1;
      if (behind) { x = W - x; y = H - y; }
      const off = behind || x < pad || x > W - pad || y < pad || y > H - pad;
      if (off) {
        // push to the screen edge along the direction from the centre
        const cx = W / 2, cy = H / 2;
        let dx = x - cx, dy = y - cy;
        if (behind && Math.abs(dy) < 1) dy = 1;
        const k = Math.min((W / 2 - pad) / Math.abs(dx || 1e-6), (H / 2 - pad) / Math.abs(dy || 1e-6));
        x = cx + dx * k; y = cy + dy * k;
      }
      el.className = `marker ${kind}${off ? " edge" : ""}`;
      el.style.display = "block";
      el.style.transform = `translate(${x}px, ${y}px) translate(-50%, -50%)`;
      el.lastChild.textContent = `${Math.round(dist)} m`;
      el.style.opacity = kind === "guard" && dist > 40 ? 0.5 : 1;
    });
    for (let i = items.length; i < this.pool.length; i++) this.pool[i].style.display = "none";
  }
}
