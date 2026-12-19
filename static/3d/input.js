// Keyboard + mouse (pointer lock), touch (move stick, look pad, buttons) and gamepads
// (Xbox / PlayStation, "standard" mapping), merged into one state the game reads each frame.

const DEAD = 0.15;
const dead = v => (Math.abs(v) < DEAD ? 0 : (v - Math.sign(v) * DEAD) / (1 - DEAD));

export class Input {
  constructor(canvas) {
    this.canvas = canvas;
    this.keys = new Set();
    this.look = { x: 0, y: 0 };      // accumulated mouse / touch look (pixels), read and cleared each frame
    this.fireQueued = false;
    this.mapQueued = false;
    this.pauseQueued = false;
    this.touchMove = { x: 0, y: 0 };
    this.touchRun = false;
    this.padPrev = [];
    this.usingPad = false;
    this.touchUI = matchMedia("(pointer: coarse)").matches || navigator.maxTouchPoints > 0;
    this.enabled = false;

    addEventListener("keydown", e => {
      if (document.activeElement && document.activeElement.tagName === "INPUT") return;
      this.keys.add(e.code);
      if (e.code === "KeyM" && !e.repeat) this.mapQueued = true;
      if (["Space", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(e.code)) e.preventDefault();
      if (e.code === "KeyF" || e.code === "Space") this.fireQueued = this.enabled;
    });
    addEventListener("keyup", e => this.keys.delete(e.code));
    addEventListener("blur", () => this.keys.clear());
    addEventListener("mousemove", e => {
      if (document.pointerLockElement === canvas) { this.look.x += e.movementX; this.look.y += e.movementY; }
    });
    canvas.addEventListener("mousedown", e => {
      if (this.touchUI || !this.enabled) return;
      if (document.pointerLockElement !== canvas) { this.lock(); return; }
      if (e.button === 0) this.fireQueued = true;
    });
    if (this.touchUI) this.setupTouch();
  }

  lock() {
    if (this.touchUI || !this.canvas.requestPointerLock) return;
    try { const p = this.canvas.requestPointerLock(); if (p && p.catch) p.catch(() => {}); } catch { /* not allowed now */ }
  }

  get locked() { return this.touchUI || document.pointerLockElement === this.canvas; }

  setupTouch() {
    document.body.classList.add("touchui");
    const stick = document.getElementById("stick"), base = document.getElementById("stickBase"), knob = document.getElementById("stickKnob");
    let stickId = null, sx = 0, sy = 0;
    stick.addEventListener("pointerdown", e => {
      stickId = e.pointerId; sx = e.clientX; sy = e.clientY;
      stick.setPointerCapture(e.pointerId);
      base.style.display = knob.style.display = "block";
      base.style.left = knob.style.left = sx + "px"; base.style.top = knob.style.top = sy + "px";
    });
    stick.addEventListener("pointermove", e => {
      if (e.pointerId !== stickId) return;
      let dx = e.clientX - sx, dy = e.clientY - sy;
      const d = Math.hypot(dx, dy), max = 55;
      if (d > max) { dx = dx / d * max; dy = dy / d * max; }
      knob.style.left = sx + dx + "px"; knob.style.top = sy + dy + "px";
      this.touchMove.x = dx / max; this.touchMove.y = dy / max;
    });
    const endStick = e => {
      if (e.pointerId !== stickId) return;
      stickId = null; this.touchMove.x = this.touchMove.y = 0;
      base.style.display = knob.style.display = "none";
    };
    stick.addEventListener("pointerup", endStick);
    stick.addEventListener("pointercancel", endStick);

    const look = document.getElementById("look");
    const last = new Map();
    look.addEventListener("pointerdown", e => { look.setPointerCapture(e.pointerId); last.set(e.pointerId, [e.clientX, e.clientY]); });
    look.addEventListener("pointermove", e => {
      const p = last.get(e.pointerId);
      if (!p) return;
      this.look.x += (e.clientX - p[0]) * 1.6; this.look.y += (e.clientY - p[1]) * 1.6;
      last.set(e.pointerId, [e.clientX, e.clientY]);
    });
    const endLook = e => last.delete(e.pointerId);
    look.addEventListener("pointerup", endLook);
    look.addEventListener("pointercancel", endLook);

    const button = (id, down, up) => {
      const b = document.getElementById(id);
      b.addEventListener("pointerdown", e => { e.preventDefault(); e.stopPropagation(); b.classList.add("down"); down(); });
      const release = () => { b.classList.remove("down"); if (up) up(); };
      b.addEventListener("pointerup", release);
      b.addEventListener("pointercancel", release);
      b.addEventListener("pointerleave", release);
    };
    button("fireBtn", () => { this.fireQueued = this.enabled; });
    button("sprintBtn", () => { this.touchRun = true; }, () => { this.touchRun = false; });
    button("mapBtn", () => { this.mapQueued = true; });
    button("pauseBtn", () => { this.pauseQueued = true; });
    addEventListener("contextmenu", e => e.preventDefault());
  }

  /** Reads everything for this frame: move (-1..1 each, x = strafe right, y = forward), look deltas
   *  in radians, and one-shot actions. */
  poll(dt) {
    const k = this.keys;
    let mx = (k.has("KeyD") || k.has("ArrowRight") ? 1 : 0) - (k.has("KeyA") || k.has("ArrowLeft") ? 1 : 0);
    let my = (k.has("KeyW") || k.has("ArrowUp") ? 1 : 0) - (k.has("KeyS") || k.has("ArrowDown") ? 1 : 0);
    let run = k.has("ShiftLeft") || k.has("ShiftRight") || this.touchRun;
    mx += this.touchMove.x; my -= this.touchMove.y;
    let yaw = -this.look.x * 0.0022, pitch = -this.look.y * 0.0022;
    this.look.x = this.look.y = 0;
    let fire = this.fireQueued, map = this.mapQueued, pause = this.pauseQueued, start = false;
    this.fireQueued = this.mapQueued = this.pauseQueued = false;

    const pads = navigator.getGamepads ? navigator.getGamepads() : [];
    for (const pad of pads) {
      if (!pad || !pad.connected) continue;
      const b = i => (pad.buttons[i] ? pad.buttons[i].value > 0.5 || pad.buttons[i].pressed : false);
      const prev = this.padPrev[pad.index] || [];
      const pressed = i => b(i) && !prev[i];
      const lx = dead(pad.axes[0] || 0), ly = dead(pad.axes[1] || 0), rx = dead(pad.axes[2] || 0), ry = dead(pad.axes[3] || 0);
      if (lx || ly || rx || ry || pad.buttons.some(x => x.pressed)) this.usingPad = true;
      mx += lx; my -= ly;
      yaw -= rx * Math.abs(rx) * 3.2 * dt;  // squared response: fine aim near the centre
      pitch -= ry * Math.abs(ry) * 2.2 * dt;
      if (b(4) || b(10)) run = true;                      // LB / L1, or left stick click
      if (pressed(7) || pressed(5)) fire = this.enabled;  // RT / R2, or RB / R1
      if (pressed(3)) map = true;                         // Y / triangle
      if (pressed(9)) pause = true;                       // Start / Options
      if (pressed(0)) start = true;                       // A / cross (menus)
      this.padPrev[pad.index] = pad.buttons.map((_, i) => b(i));
    }
    const len = Math.hypot(mx, my);
    if (len > 1) { mx /= len; my /= len; }
    return { mx, my, run, yaw, pitch, fire, map, pause, start };
  }
}
