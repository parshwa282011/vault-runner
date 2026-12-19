// Vault Runner page: input, drawing and the leaderboard. The game itself runs in
// vault-client.wasm (Rust + the Parshwa libraries); this file only talks to it.
//
// vr_state() layout (int32): 0 width, 1 height, 2 status (1 playing, 2 over), 3 level, 4 score,
// 5 gems left, 6 gems total, 7-8 player x/y, 9-10 exit x/y, 11 exit open, 12 guard count,
// 13 gem count, 14 guard step ms, 15 player step ms, 16 seed, 17 seconds in level,
// then guards (x, y, chasing), gems (x, y), then ammo, gun count, kills, and guns (x, y).

// Emscripten's loader (vault-client.js) reads the global Module; everything else stays private.
var Module = {
  print: text => console.log(text),
  printErr: text => console.warn(text),
  onRuntimeInitialized() { window.vaultReady(); },
};

(() => {
"use strict";

const TILE = 24, W = 37, H = 21; // map size in tiles (matches the wasm module)
const $ = id => document.getElementById(id);
const canvas = $("map"), ctx = canvas.getContext("2d");
// ?debug=true: draws each guard's route and target, and Z stops the guards for 5 s.
const DEBUG = new URLSearchParams(location.search).get("debug") === "true";
const FREEZE_MS = 5000;
let M = null, run = null, view = null, last = 0, submitted = false, online = true, shot = null;

window.vaultReady = () => {
  M = Module;
  $("play").disabled = false;
  $("play").textContent = "Play";
  loadBoard();
};

// ---------------------------------------------------------------- talking to the wasm module
function cstr(text) {
  const size = M.lengthBytesUTF8(text) + 1, p = M._malloc(size);
  M.stringToUTF8(text, p, size);
  return p;
}

function withStr(texts, fn) {
  const ptrs = texts.map(cstr);
  try { return fn(...ptrs); } finally { ptrs.forEach(p => M._free(p)); }
}

function readState() {
  const p = M._vr_state() >> 2, h = M.HEAP32;
  const s = { w: h[p], h: h[p + 1], status: h[p + 2], level: h[p + 3], score: h[p + 4], gemsLeft: h[p + 5],
              gemsTotal: h[p + 6], player: [h[p + 7], h[p + 8]], exit: [h[p + 9], h[p + 10]], open: h[p + 11],
              seed: h[p + 16], seconds: h[p + 17], guardMs: h[p + 14], playerMs: h[p + 15], guards: [], gems: [] };
  let i = p + 18;
  for (let g = 0; g < h[p + 12]; g++, i += 3) s.guards.push({ x: h[i], y: h[i + 1], chasing: h[i + 2] });
  for (let g = 0; g < h[p + 13]; g++, i += 2) s.gems.push([h[i], h[i + 1]]);
  s.ammo = h[i]; s.kills = h[i + 2]; s.guns = [];
  const guns = h[i + 1];
  i += 3;
  for (let g = 0; g < guns; g++, i += 2) s.guns.push([h[i], h[i + 1]]);
  const t = M._vr_tiles();
  s.tiles = M.HEAPU8.slice(t, t + s.w * s.h);
  return s;
}

// ---------------------------------------------------------------- server
// Where the API lives: config.js sets window.VAULT_API (empty = the same server as this page).
const API_BASE = (window.VAULT_API || "").replace(/\/$/, "");

async function api(path, body) {
  const response = await fetch(API_BASE + path, body === undefined ? {} : { method: "POST", body, headers: { "Content-Type": "application/json" } });
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || response.statusText);
  return data;
}

async function loadBoard(highlight) {
  try {
    showBoard(await api("/api/scores?board=normal"), highlight);
  } catch {
    online = false;
    $("board").innerHTML = '<li class="empty" style="display:block">Leaderboard offline: start vault-server to save scores.</li>';
  }
}

function showBoard(scores, highlight) {
  const board = $("board");
  board.innerHTML = "";
  if (!scores.length) board.innerHTML = '<li class="empty" style="display:block">No scores yet. Be the first!</li>';
  scores.forEach((s, i) => {
    const li = document.createElement("li");
    if (i + 1 === highlight) li.className = "me";
    const name = document.createElement("span"); name.textContent = s.name;
    const score = document.createElement("b"); score.textContent = s.score;
    const lvl = document.createElement("span"); lvl.className = "lvl"; lvl.textContent = `level ${s.level} · ${(s.when || "").slice(0, 10)}`;
    li.append(name, score, lvl);
    board.append(li);
  });
}

// ---------------------------------------------------------------- game flow
async function start() {
  const wanted = withStr([location.href], url => M._vr_seed_from_url(url));
  run = null;
  try {
    run = await api("/api/start?board=normal" + (wanted ? `&seed=${wanted}` : ""), "");
  } catch {
    online = false;
  }
  const seed = run ? run.seed : (wanted || 1 + Math.floor(Math.random() * 999999));
  M._vr_start(seed, performance.now());
  view = null;
  submitted = false;
  $("start").hidden = true;
  $("over").hidden = true;
  $("seed").textContent = `map #${seed}`;
  canvas.focus();
}

function gameOver(s) {
  $("final").textContent = s.score;
  $("summary").textContent = `Level ${s.level}, ${s.gemsTotal - s.gemsLeft} of ${s.gemsTotal} gems on this floor. Map #${s.seed}.`;
  const saveable = online && run;
  $("msg").textContent = saveable ? "" : "Leaderboard offline: this score can't be saved.";
  $("submit").disabled = !saveable;
  $("name").value = localStorage.getItem("vault-name") || "";
  $("over").hidden = false;
  if (saveable) $("name").focus();
}

async function submit() {
  const name = $("name").value.trim();
  if (!name) { $("msg").textContent = "Type a name first."; return; }
  if (submitted) return;
  localStorage.setItem("vault-name", name);
  $("submit").disabled = true;
  const body = withStr([run.token, name], (t, n) => M.UTF8ToString(M._vr_submit_json(t, n)));
  try {
    const result = await api("/api/scores", body);
    submitted = true;
    showBoard(result.scores, result.rank);
    $("msg").textContent = result.rank ? `Saved: you're #${result.rank}!` : "Saved, but it's not in the top 10 this time.";
    $("msg").style.color = "var(--green)";
  } catch (e) {
    $("msg").textContent = e.message;
    $("msg").style.color = "";
    $("submit").disabled = false;
  }
}

// ---------------------------------------------------------------- input
const KEYS = { ArrowUp: 1, KeyW: 1, ArrowDown: 2, KeyS: 2, ArrowLeft: 3, KeyA: 3, ArrowRight: 4, KeyD: 4 };
addEventListener("keydown", e => {
  if (document.activeElement === $("name")) { if (e.key === "Enter") submit(); return; }
  const dir = KEYS[e.code];
  if (dir && M) { e.preventDefault(); if (!e.repeat) M._vr_input(dir, 1); }
  if (e.key === "Enter" && !$("start").hidden && M) start();
  if (DEBUG && e.code === "KeyZ" && !e.repeat) freeze();
});
addEventListener("keyup", e => { const dir = KEYS[e.code]; if (dir && M) M._vr_input(dir, 0); });
// Phones and tablets get on-screen direction buttons (hold to keep moving, tap for one step).
const mobile = matchMedia("(pointer: coarse)").matches || navigator.maxTouchPoints > 0 ||
               /Android|iPhone|iPad|iPod|Mobile/i.test(navigator.userAgent);
document.body.classList.toggle("mobile", mobile);
for (const b of document.querySelectorAll("#pad button")) {
  const dir = +b.dataset.dir;
  b.addEventListener("pointerdown", e => {
    e.preventDefault();
    b.setPointerCapture(e.pointerId); // keep the press even if the finger slides a little
    b.classList.add("down");
    if (M) M._vr_input(dir, 1);
  });
  const release = () => { b.classList.remove("down"); if (M) M._vr_input(dir, 0); };
  for (const up of ["pointerup", "pointercancel", "lostpointercapture"]) b.addEventListener(up, release);
  b.addEventListener("contextmenu", e => e.preventDefault()); // no long-press menu
}
function freeze() {
  if (M && $("start").hidden) M._vr_freeze(FREEZE_MS);
}
if (DEBUG) {
  document.body.classList.add("debug");
  $("freeze").onclick = freeze;
}
// Click or tap a guard to shoot it (needs ammo, a straight row or column and no wall between).
canvas.addEventListener("pointerdown", e => {
  if (!M || !$("start").hidden || !$("over").hidden) return;
  const r = canvas.getBoundingClientRect();
  const tx = Math.floor((e.clientX - r.left) / r.width * W), ty = Math.floor((e.clientY - r.top) / r.height * H);
  const s = readState();
  // forgive a tap on the tile next to a guard (fingers are wide)
  const near = s.guards.find(g => g.x === tx && g.y === ty) ||
               s.guards.find(g => Math.abs(g.x - tx) + Math.abs(g.y - ty) === 1 && (g.x === s.player[0] || g.y === s.player[1]));
  if (!near) return;
  e.preventDefault();
  const idx = s.guards.indexOf(near);
  if (M._vr_shoot(near.x, near.y)) {
    if (view) view.guards.splice(idx, 1); // the guard is gone: drop its drawn position too
    const c = v => v * TILE + TILE / 2;
    shot = { at: performance.now(), from: [c(view.player[0]), c(view.player[1])], to: [c(near.x), c(near.y)] };
  } else {
    $("ammo").parentElement.classList.add("nope");
    setTimeout(() => $("ammo").parentElement.classList.remove("nope"), 300);
  }
});
$("play").onclick = start;
$("again").onclick = start;
$("submit").onclick = submit;

// ---------------------------------------------------------------- drawing
function smooth(from, to, dt, speed) {
  const k = 1 - Math.exp(-dt * speed);
  return from + (to - from) * k;
}

function frame(now) {
  requestAnimationFrame(frame);
  const dt = Math.min(0.1, (now - last) / 1000);
  last = now;
  if (!M || !$("start").hidden) { drawIdle(now); return; }
  M._vr_tick(now);
  const events = M.UTF8ToString(M._vr_events());
  const s = readState();
  if (!view || view.level !== s.level) {
    view = { level: s.level, player: [...s.player], guards: s.guards.map(g => [g.x, g.y]), flash: 0 };
  }
  if (view.guards.length > s.guards.length) view.guards.length = s.guards.length;
  while (view.guards.length < s.guards.length) view.guards.push([s.guards[view.guards.length].x, s.guards[view.guards.length].y]);
  view.player = view.player.map((v, i) => smooth(v, s.player[i], dt, 1000 / s.playerMs * 2.2));
  view.guards = view.guards.map((g, n) => g.map((v, i) => smooth(v, i ? s.guards[n].y : s.guards[n].x, dt, 1000 / s.guardMs * 2.2)));
  if (events.includes("gem")) view.flash = 1;
  view.flash = Math.max(0, view.flash - dt * 3);
  draw(s, now);
  $("level").textContent = s.level;
  $("score").textContent = s.score;
  $("gems").textContent = `${s.gemsTotal - s.gemsLeft}/${s.gemsTotal}`;
  $("guards").textContent = s.guards.length;
  $("ammo").textContent = s.ammo;
  $("time").textContent = s.seconds;
  if (DEBUG) {
    const left = M._vr_freeze_left();
    $("freeze").textContent = left > 0 ? `Frozen ${(left / 1000).toFixed(1)} s` : "Freeze (Z)";
    $("freeze").disabled = left > 0 || s.status === 2;
  }
  if (s.status === 2 && $("over").hidden) gameOver(s);
}

function resize() {
  const ratio = window.devicePixelRatio || 1;
  canvas.width = W * TILE * ratio;
  canvas.height = H * TILE * ratio;
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
}

function draw(s, now) {
  ctx.fillStyle = "#0e1220";
  ctx.fillRect(0, 0, s.w * TILE, s.h * TILE);
  for (let y = 0; y < s.h; y++) {
    for (let x = 0; x < s.w; x++) {
      if (s.tiles[y * s.w + x]) {
        ctx.fillStyle = "#2a3350";
        ctx.fillRect(x * TILE, y * TILE, TILE, TILE);
        ctx.fillStyle = "#38436a";
        ctx.fillRect(x * TILE, y * TILE, TILE, 4);
      } else if ((x + y) % 2 === 0) {
        ctx.fillStyle = "#111628";
        ctx.fillRect(x * TILE, y * TILE, TILE, TILE);
      }
    }
  }
  // exit door
  const [ex, ey] = s.exit, pulse = 0.5 + 0.5 * Math.sin(now / 250);
  ctx.fillStyle = s.open ? `rgba(95,224,138,${0.55 + 0.45 * pulse})` : "#3b4256";
  ctx.fillRect(ex * TILE + 4, ey * TILE + 2, TILE - 8, TILE - 4);
  ctx.fillStyle = s.open ? "#0e1220" : "#7a8199";
  ctx.fillRect(ex * TILE + TILE - 10, ey * TILE + TILE / 2, 3, 3);
  // gems
  for (const [gx, gy] of s.gems) {
    const cx = gx * TILE + TILE / 2, cy = gy * TILE + TILE / 2, r = 6 + Math.sin(now / 200 + gx + gy);
    ctx.fillStyle = "#f5c542";
    ctx.beginPath();
    ctx.moveTo(cx, cy - r); ctx.lineTo(cx + r, cy); ctx.lineTo(cx, cy + r); ctx.lineTo(cx - r, cy);
    ctx.fill();
  }
  // guns: a small pistol shape you can pick up (2 shots each)
  for (const [gx, gy] of s.guns) {
    const x = gx * TILE, y = gy * TILE, bob = Math.sin(now / 300 + gx) * 1.5;
    ctx.fillStyle = "rgba(79,216,232,0.15)";
    ctx.beginPath(); ctx.arc(x + TILE / 2, y + TILE / 2, TILE * 0.45, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = "#c9d2e8";
    ctx.fillRect(x + 5, y + 8 + bob, 14, 5);   // barrel
    ctx.fillRect(x + 6, y + 12 + bob, 5, 7);   // grip
    ctx.fillStyle = "#4fd8e8";
    ctx.fillRect(x + 17, y + 9 + bob, 2, 3);   // muzzle
  }
  if (DEBUG) drawGuardRoutes(s);
  // guards
  s.guards.forEach((g, n) => {
    const [vx, vy] = view.guards[n];
    const cx = vx * TILE + TILE / 2, cy = vy * TILE + TILE / 2;
    if (g.chasing) {
      ctx.fillStyle = "rgba(255,93,93,0.12)";
      ctx.beginPath(); ctx.arc(cx, cy, TILE * 1.4, 0, Math.PI * 2); ctx.fill();
    }
    ctx.fillStyle = g.chasing ? "#ff5d5d" : "#b54a55";
    ctx.beginPath(); ctx.arc(cx, cy, TILE * 0.38, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = "#0e1220";
    ctx.fillRect(cx - 5, cy - 3, 3, 3); ctx.fillRect(cx + 2, cy - 3, 3, 3);
    if (g.chasing) { ctx.fillStyle = "#ffd1d1"; ctx.font = "bold 12px system-ui"; ctx.fillText("!", cx - 2, cy - 11); }
  });
  // player
  const px = view.player[0] * TILE + TILE / 2, py = view.player[1] * TILE + TILE / 2;
  if (shot && now - shot.at < 220) { // tracer from the player to the guard that was hit
    const k = 1 - (now - shot.at) / 220;
    ctx.strokeStyle = `rgba(255,240,180,${k})`;
    ctx.lineWidth = 3;
    ctx.beginPath(); ctx.moveTo(shot.from[0], shot.from[1]); ctx.lineTo(shot.to[0], shot.to[1]); ctx.stroke();
    ctx.fillStyle = `rgba(255,93,93,${k * 0.6})`;
    ctx.beginPath(); ctx.arc(shot.to[0], shot.to[1], TILE * (0.6 + (1 - k)), 0, Math.PI * 2); ctx.fill();
  }
  ctx.fillStyle = view.flash > 0 ? `rgba(245,197,66,${0.35 * view.flash})` : "rgba(79,216,232,0.15)";
  ctx.beginPath(); ctx.arc(px, py, TILE * (0.7 + 0.4 * view.flash), 0, Math.PI * 2); ctx.fill();
  ctx.fillStyle = "#4fd8e8";
  ctx.beginPath(); ctx.arc(px, py, TILE * 0.36, 0, Math.PI * 2); ctx.fill();
  if (DEBUG && M._vr_freeze_left() > 0) {
    ctx.fillStyle = "rgba(120,180,255,0.12)";
    ctx.fillRect(0, 0, s.w * TILE, s.h * TILE);
    ctx.fillStyle = "#cfe3ff"; ctx.font = "bold 16px system-ui";
    ctx.fillText(`FROZEN ${(M._vr_freeze_left() / 1000).toFixed(1)} s`, 10, 22);
  }
}

// Debug: every guard's A* route to where it's going. Red = chasing you, amber = patrolling.
// The next tiles it will step on are filled in, and its target is marked with an X.
function drawGuardRoutes(s) {
  const lines = M.UTF8ToString(M._vr_guard_paths()).split("\n").filter(Boolean);
  const mid = v => v * TILE + TILE / 2;
  lines.forEach(line => {
    const [flag, ...spots] = line.split(" ");
    const route = spots.map(p => p.split(",").map(Number));
    const chasing = flag === "1", color = chasing ? "255,93,93" : "245,170,66";
    for (const [x, y] of route.slice(1, 4)) {
      ctx.fillStyle = `rgba(${color},0.22)`;
      ctx.fillRect(x * TILE + 2, y * TILE + 2, TILE - 4, TILE - 4);
    }
    if (route.length > 1) {
      ctx.strokeStyle = `rgba(${color},0.75)`;
      ctx.lineWidth = 2;
      ctx.setLineDash(chasing ? [] : [5, 4]);
      ctx.beginPath();
      route.forEach(([x, y], i) => (i ? ctx.lineTo(mid(x), mid(y)) : ctx.moveTo(mid(x), mid(y))));
      ctx.stroke();
      ctx.setLineDash([]);
      const [tx, ty] = route[route.length - 1];
      ctx.beginPath();
      ctx.moveTo(mid(tx) - 5, mid(ty) - 5); ctx.lineTo(mid(tx) + 5, mid(ty) + 5);
      ctx.moveTo(mid(tx) + 5, mid(ty) - 5); ctx.lineTo(mid(tx) - 5, mid(ty) + 5);
      ctx.stroke();
    }
  });
  // How far guards notice you: 8 steps (Manhattan distance).
  ctx.strokeStyle = "rgba(255,255,255,0.10)";
  ctx.lineWidth = 1;
  for (const g of s.guards) {
    const cx = mid(g.x), cy = mid(g.y), r = 8 * TILE;
    ctx.beginPath();
    ctx.moveTo(cx, cy - r); ctx.lineTo(cx + r, cy); ctx.lineTo(cx, cy + r); ctx.lineTo(cx - r, cy); ctx.closePath();
    ctx.stroke();
  }
}

function drawIdle(now) {
  ctx.fillStyle = "#0e1220";
  ctx.fillRect(0, 0, W * TILE, H * TILE);
  ctx.strokeStyle = "rgba(245,197,66,0.08)";
  for (let i = 0; i < 12; i++) {
    ctx.beginPath(); ctx.arc(372, 204, ((now / 40 + i * 40) % 480), 0, Math.PI * 2); ctx.stroke();
  }
}

resize();
addEventListener("resize", resize);
requestAnimationFrame(frame);
window.vaultState = () => readState(); // handy in the browser console
})();
