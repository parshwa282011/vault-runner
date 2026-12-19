// Vault Runner 3D: first-person horror. The wasm module (Rust + Playgrid/Hostwell) builds every
// level and the guards' routes; Three.js draws it. Scores go to their own leaderboard (board=3d).
import * as THREE from "./vendor/three.module.js";
import { World, T, glowSprite } from "./world.js";
import { Guards } from "./guards.js";
import { Player } from "./player.js";
import { Input } from "./input.js";
import { Hud } from "./hud.js";
import { Audio } from "./audio.js";

const $ = id => document.getElementById(id);
const API = (window.VAULT_API || "").replace(/\/$/, "");
const MAX_AMMO = 3, RELOAD_S = 10, KILL_POINTS = 25;

// ------------------------------------------------------------------ renderer and scene
const canvas = $("view");
const input = new Input(canvas);
const mobile = input.touchUI;
const quality = { shadows: !mobile, lamps: mobile ? 4 : 7, ratio: mobile ? 1.25 : 2 };
const renderer = new THREE.WebGLRenderer({ canvas, antialias: !mobile, powerPreference: "high-performance" });
renderer.setPixelRatio(Math.min(devicePixelRatio || 1, quality.ratio));
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.15;
renderer.shadowMap.enabled = quality.shadows;
renderer.shadowMap.type = THREE.PCFShadowMap;
const scene = new THREE.Scene();
scene.background = new THREE.Color(0x000000);
scene.fog = new THREE.FogExp2(0x050506, 0.07);
const camera = new THREE.PerspectiveCamera(72, 1, 0.05, 120);
scene.add(camera);
scene.add(new THREE.HemisphereLight(0x2a3040, 0x080604, 0.6));

// Flashlight: a spot light that follows the view, with a slight lag so it feels hand-held.
const flashlight = new THREE.SpotLight(0xfff1d8, 60, 28, 0.42, 0.55, 1.6);
flashlight.castShadow = quality.shadows;
flashlight.shadow.mapSize.set(1024, 1024);
flashlight.shadow.camera.near = 0.2;
flashlight.shadow.bias = -0.0005;
camera.add(flashlight);
flashlight.position.set(-0.22, -0.05, 0.1); // left hand, so the pistol stays out of the beam
camera.add(flashlight.target);
flashlight.target.position.set(0, 0, -5);
const fill = new THREE.PointLight(0x8899aa, 0.8, 6, 2); // faint spill around you
fill.position.set(0, 0.4, 0.8);
camera.add(fill);

// Pistol model held in view, plus the muzzle flash.
const gun = new THREE.Group();
{
  // a faint glow of their own so the pistol never disappears in the dark
  const metal = new THREE.MeshStandardMaterial({ color: 0x23252b, roughness: 0.35, metalness: 0.85, emissive: 0x15171c });
  const grip = new THREE.MeshStandardMaterial({ color: 0x15110e, roughness: 0.8, emissive: 0x0c0a08 });
  const box = (w, h, d, m, x, y, z, rx = 0) => { const b = new THREE.Mesh(new THREE.BoxGeometry(w, h, d), m); b.position.set(x, y, z); b.rotation.x = rx; gun.add(b); };
  box(0.05, 0.055, 0.26, metal, 0, 0, -0.1);           // slide
  box(0.042, 0.035, 0.22, metal, 0, -0.04, -0.09);     // frame
  box(0.045, 0.13, 0.055, grip, 0, -0.1, 0.0, 0.25);   // grip
  box(0.012, 0.012, 0.02, metal, 0, 0.034, -0.215);    // sight
}
gun.scale.setScalar(0.75);
gun.position.set(0.17, -0.17, -0.42);
camera.add(gun);
const flash = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowSprite("rgba(255,220,140,1)"), blending: THREE.AdditiveBlending, transparent: true, depthWrite: false, opacity: 0 }));
flash.position.set(0.17, -0.14, -0.62);
flash.scale.set(0.35, 0.35, 1);
camera.add(flash);
const flashLight = new THREE.PointLight(0xffc070, 0, 9, 2);
flashLight.position.copy(flash.position);
camera.add(flashLight);
const tracerMat = new THREE.LineBasicMaterial({ color: 0xffe0a0, transparent: true, opacity: 0 });
const tracer = new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(), new THREE.Vector3()]), tracerMat);
tracer.frustumCulled = false;
scene.add(tracer);

const hud = new Hud();
const audio = new Audio();

function resize() {
  renderer.setSize(innerWidth, innerHeight, false);
  camera.aspect = innerWidth / innerHeight;
  camera.updateProjectionMatrix();
}
addEventListener("resize", resize);
resize();

// ------------------------------------------------------------------ game state
let M = null;
const game = { state: "title", level: 1, score: 0, seed: 1, run: null, ammo: MAX_AMMO, maxAmmo: MAX_AMMO, reloadT: 0,
               reloadEvery: RELOAD_S, levelTime: 0, gemsTaken: 0, exitOpen: false, kills: 0, camera };
let levelGroup = null, recoil = 0, flashT = 0, tracerT = 0, scareT = 0;

function readLevel(seed, level) {
  const p = M._vr3_build(seed, level) >> 2, h = M.HEAP32;
  const w = h[p], hh = h[p + 1], gems = h[p + 6], guards = h[p + 7];
  const info = { w, h: hh, spawn: [h[p + 2], h[p + 3]], exit: [h[p + 4], h[p + 5]], gemSpots: [], guardSpots: [] };
  let i = p + 8;
  for (let k = 0; k < gems; k++, i += 2) info.gemSpots.push([h[i], h[i + 1]]);
  for (let k = 0; k < guards; k++, i += 2) info.guardSpots.push([h[i], h[i + 1]]);
  const t = M._vr3_tiles();
  return new World(info, M.HEAPU8.slice(t, t + w * hh));
}

function buildLevel() {
  if (levelGroup) { scene.remove(levelGroup); disposeTree(levelGroup); }
  if (game.guards) game.guards.dispose(scene);
  const world = readLevel(game.seed, game.level);
  levelGroup = world.build(renderer, quality);
  scene.add(levelGroup);
  game.world = world;
  game.guards = new Guards(world, scene, game.level, M);
  const start = world.center(world.spawn[0], world.spawn[1]);
  const keepView = game.player ? { yaw: game.player.yaw, stamina: game.player.stamina } : null;
  game.player = new Player(start);
  // face into the level: towards the open side of the first room
  game.player.yaw = keepView ? keepView.yaw : Math.PI * 0.75;
  game.gemsTaken = 0;
  game.exitOpen = false;
  game.levelTime = 0;
  hud.newLevel(world);
  hud.message(`Level ${game.level}: find ${world.gems.length} gems`, 3);
}

function disposeTree(obj) {
  obj.traverse(o => {
    if (o.geometry) o.geometry.dispose();
    if (o.material) (Array.isArray(o.material) ? o.material : [o.material]).forEach(m => { if (m.map) m.map.dispose(); m.dispose(); });
  });
}

// ------------------------------------------------------------------ server
async function api(path, body) {
  const r = await fetch(API + path, body === undefined ? {} : { method: "POST", body, headers: { "Content-Type": "application/json" } });
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(data.error || `HTTP ${r.status}`);
  return data;
}

function showBoard(list, el, highlight) {
  el.innerHTML = "";
  if (!list || !list.length) { el.innerHTML = "<li>No scores yet. Be the first!</li>"; return; }
  list.forEach((s, i) => {
    const li = document.createElement("li");
    li.textContent = `${s.name} — ${s.score} (level ${s.level})`;
    if (highlight === i + 1) li.className = "me";
    el.appendChild(li);
  });
}

async function loadBoards(highlight) {
  try {
    const list = await api("/api/scores?board=3d");
    showBoard(list, $("board"), highlight); showBoard(list, $("board2"), highlight);
  } catch { $("board").innerHTML = $("board2").innerHTML = "<li>Leaderboard offline.</li>"; }
}

// ------------------------------------------------------------------ flow
async function startGame() {
  audio.start();
  $("title").hidden = $("over").hidden = $("paused").hidden = true;
  $("hud").hidden = false;
  $("touch").hidden = !mobile;
  const wanted = Number(new URLSearchParams(location.search).get("seed")) || 0;
  game.run = null;
  try { game.run = await api("/api/start?board=3d" + (wanted ? `&seed=${wanted}` : ""), ""); } catch { /* offline: can't save */ }
  game.seed = game.run ? game.run.seed : (wanted || 1 + Math.floor(Math.random() * 999999));
  game.level = 1; game.score = 0; game.kills = 0; game.ammo = MAX_AMMO; game.reloadT = 0;
  game.player = null;
  buildLevel();
  game.state = "play";
  game.saved = false;
  input.enabled = true;
  input.lock();
}

function pause(on) {
  if (game.state !== "play" && game.state !== "paused") return;
  game.state = on ? "paused" : "play";
  $("paused").hidden = !on;
  if (!on) input.lock();
}

function gameOver(caught) {
  game.state = "over";
  input.enabled = false;
  if (document.exitPointerLock && document.pointerLockElement) document.exitPointerLock();
  if (caught) { audio.scream(); scareT = 1; }
  setTimeout(() => {
    $("overTitle").textContent = caught ? "They got you." : "Run over.";
    $("final").textContent = game.score;
    $("summary").textContent = `level ${game.level}, ${game.kills} guards down, map #${game.seed}`;
    $("saveMsg").textContent = game.run ? "" : "Leaderboard offline: this score can't be saved.";
    $("save").disabled = !game.run;
    try { $("name").value = localStorage.getItem("vault-name") || ""; } catch { /* no storage */ }
    $("over").hidden = false;
    $("hud").hidden = true;
    $("touch").hidden = true;
    loadBoards();
  }, caught ? 1100 : 0);
}

async function save() {
  const name = $("name").value.trim();
  if (!name) { $("saveMsg").textContent = "Type a name first."; return; }
  if (game.saved || !game.run) return;
  try { localStorage.setItem("vault-name", name); } catch { /* no storage */ }
  $("save").disabled = true;
  try {
    const r = await api("/api/scores", JSON.stringify({ token: game.run.token, name, score: game.score, level: game.level }));
    game.saved = true;
    showBoard(r.scores, $("board2"), r.rank); showBoard(r.scores, $("board"), r.rank);
    $("saveMsg").textContent = r.rank ? `Saved: you're #${r.rank} in 3D!` : "Saved, but it's not in the top 10 this time.";
  } catch (e) {
    $("saveMsg").textContent = e.message;
    $("save").disabled = false;
  }
}

$("play").onclick = startGame;
$("again").onclick = startGame;
$("save").onclick = save;
$("resume").onclick = () => pause(false);
$("name").addEventListener("keydown", e => { if (e.key === "Enter") save(); });
document.addEventListener("pointerlockchange", () => {
  if (!input.touchUI && game.state === "play" && document.pointerLockElement !== canvas && !input.usingPad) pause(true);
});
$("paused").addEventListener("click", e => { if (e.target.id !== "resume") pause(false); });

// ------------------------------------------------------------------ shooting
const ray = new THREE.Vector3(), origin = new THREE.Vector3();
function shoot() {
  if (game.ammo <= 0) { audio.click(); hud.message("Out of rounds — wait for the reload", 1.2); return; }
  game.ammo -= 1;
  recoil = 1; flashT = 0.06;
  audio.shot();
  camera.getWorldPosition(origin);
  camera.getWorldDirection(ray);
  // walls stop bullets; so do floor and ceiling
  let max = game.world.castRay(origin.x, origin.z, ray.x / (Math.hypot(ray.x, ray.z) || 1), ray.z / (Math.hypot(ray.x, ray.z) || 1), 60);
  max /= Math.max(1e-3, Math.hypot(ray.x, ray.z)); // castRay measures along the floor
  if (ray.y < 0) max = Math.min(max, (origin.y) / -ray.y);
  if (ray.y > 0) max = Math.min(max, (3.2 - origin.y) / ray.y);
  const hit = game.guards.hit(origin, ray, max);
  const end = origin.clone().addScaledVector(ray, hit ? hit.t : max);
  tracer.geometry.setFromPoints([origin.clone().addScaledVector(ray, 0.6).add(new THREE.Vector3(0, -0.12, 0)), end]);
  tracerT = 0.08;
  if (hit) {
    game.guards.kill(hit.guard);
    game.score += KILL_POINTS;
    game.kills += 1;
    audio.kill();
    hud.message(`Guard down  +${KILL_POINTS}`, 1.5);
    document.querySelector(".cross").classList.add("hit");
    setTimeout(() => document.querySelector(".cross").classList.remove("hit"), 200);
  }
}

// ------------------------------------------------------------------ main loop
let last = performance.now();
function frame(now) {
  requestAnimationFrame(frame);
  const dt = Math.min(0.05, (now - last) / 1000);
  last = now;
  const inp = input.poll(dt);

  if (game.state === "title" || game.state === "over") {
    if (inp.start) { if (game.state === "title" && !$("play").disabled) startGame(); else if (game.state === "over") startGame(); }
    // slow drift through the level behind the menus
    if (game.world) { camera.rotation.y += dt * 0.05; }
    if (scareT > 0) { scareT = Math.max(0, scareT - dt); $("scare").style.opacity = scareT; }
    renderer.render(scene, camera);
    return;
  }
  if (inp.pause) pause(game.state === "play");
  if (game.state === "paused") { if (inp.start) pause(false); renderer.render(scene, camera); return; }

  const { world, player, guards } = game;
  player.update(dt, inp, world);
  player.placeCamera(camera);
  if (inp.map) $("minimap").classList.toggle("big");
  if (inp.fire) shoot();

  // reload: one round every 10 s
  if (game.ammo < MAX_AMMO) {
    game.reloadT += dt;
    if (game.reloadT >= RELOAD_S) { game.reloadT = 0; game.ammo += 1; audio.reload(); }
  } else game.reloadT = 0;

  game.levelTime += dt;
  // gems
  for (const g of world.gems) {
    if (g.taken) continue;
    if (Math.hypot(g.holder.position.x - player.pos.x, g.holder.position.z - player.pos.z) < 0.9) {
      g.taken = true; g.holder.visible = false;
      game.gemsTaken += 1; game.score += 10;
      audio.gem();
      if (game.gemsTaken === world.gems.length) { game.exitOpen = true; audio.exitOpen(); hud.message("The exit lift is open — get out!", 3); }
      else hud.message(`Gem ${game.gemsTaken} of ${world.gems.length}`, 1.2);
    }
  }
  // exit
  const [ex, ey] = world.exit;
  const ep = world.center(ex, ey);
  if (game.exitOpen && Math.hypot(ep.x - player.pos.x, ep.z - player.pos.z) < 1.0) {
    const secs = Math.floor(game.levelTime);
    game.score += 100 * game.level + 2 * Math.max(0, 120 - secs);
    game.level += 1;
    audio.exitOpen();
    buildLevel();
    return;
  }

  const event = guards.update(dt, now, player);
  if (event === "spotted") { audio.growl(); hud.message("It sees you. RUN.", 1.5); }
  if (event === "caught") { gameOver(true); return; }

  world.update(dt, now, game.exitOpen);
  audio.update(dt, player.moving, player.running, guards.nearest(player.pos));

  // gun animation
  recoil = Math.max(0, recoil - dt * 6);
  gun.position.set(0.17 + Math.cos(player.bob) * 0.006, -0.17 + Math.abs(Math.sin(player.bob)) * 0.008 + recoil * 0.02, -0.42 + recoil * 0.05);
  gun.rotation.x = recoil * 0.35;
  flashT = Math.max(0, flashT - dt);
  flash.material.opacity = flashT > 0 ? 1 : 0;
  flash.material.rotation = Math.random() * 6;
  flashLight.intensity = flashT > 0 ? 25 : 0;
  tracerT = Math.max(0, tracerT - dt);
  tracerMat.opacity = tracerT * 10;
  // the flashlight wobbles a little
  flashlight.target.position.set(Math.sin(now * 0.0013) * 0.12, Math.sin(now * 0.0021) * 0.08, -5);

  hud.update(dt, game);
  renderer.render(scene, camera);
}
requestAnimationFrame(frame);

// ------------------------------------------------------------------ start-up
function wasmReady() {
  M = window.vaultWasm;
  $("play").disabled = false;
  $("play").textContent = "Enter the vault";
  // a level to look at behind the title screen
  game.seed = 1 + Math.floor(Math.random() * 999999);
  buildLevel();
  const p = game.world.center(game.world.spawn[0], game.world.spawn[1]);
  camera.position.set(p.x, 1.62, p.z);
  camera.rotation.set(0, Math.PI * 0.75, 0, "YXZ");
}
if (window.vaultWasm) wasmReady(); else addEventListener("vault-wasm", wasmReady, { once: true });
loadBoards();

// For automated tests: read the game and drive it without a mouse.
window.vault3d = { game, shoot, startGame, THREE };
