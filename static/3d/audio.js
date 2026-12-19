// Every sound is made here with WebAudio (no sound files): a low drone, footsteps, the heartbeat
// that speeds up as guards get close, gunshots, gem chimes, growls and the scream when caught.

export class Audio {
  constructor() { this.ctx = null; this.beatTimer = 0; this.stepTimer = 0; }

  /** Must be called from a click / tap / key press (browsers only allow sound after one). */
  start() {
    if (this.ctx) { if (this.ctx.state === "suspended") this.ctx.resume(); return; }
    const AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) return;
    this.ctx = new AC();
    this.master = this.ctx.createGain();
    this.master.gain.value = 0.8;
    this.master.connect(this.ctx.destination);
    this.noiseBuf = this.ctx.createBuffer(1, this.ctx.sampleRate, this.ctx.sampleRate);
    const d = this.noiseBuf.getChannelData(0);
    for (let i = 0; i < d.length; i++) d[i] = Math.random() * 2 - 1;
    this.drone();
  }

  noise(duration, filterFreq, gain, type = "lowpass", when = 0) {
    const c = this.ctx, t = c.currentTime + when;
    const src = c.createBufferSource(); src.buffer = this.noiseBuf;
    const f = c.createBiquadFilter(); f.type = type; f.frequency.value = filterFreq;
    const g = c.createGain();
    g.gain.setValueAtTime(gain, t); g.gain.exponentialRampToValueAtTime(0.001, t + duration);
    src.connect(f).connect(g).connect(this.master);
    src.start(t, Math.random() * 0.5); src.stop(t + duration + 0.05);
  }

  tone(freq, duration, gain, type = "sine", when = 0, slideTo) {
    const c = this.ctx, t = c.currentTime + when;
    const o = c.createOscillator(); o.type = type; o.frequency.setValueAtTime(freq, t);
    if (slideTo) o.frequency.exponentialRampToValueAtTime(slideTo, t + duration);
    const g = c.createGain();
    g.gain.setValueAtTime(0.0001, t); g.gain.exponentialRampToValueAtTime(gain, t + 0.01);
    g.gain.exponentialRampToValueAtTime(0.0001, t + duration);
    o.connect(g).connect(this.master);
    o.start(t); o.stop(t + duration + 0.05);
  }

  drone() {
    const c = this.ctx;
    const g = c.createGain(); g.gain.value = 0.05; g.connect(this.master);
    for (const f of [41.2, 41.9, 61.7]) {
      const o = c.createOscillator(); o.type = "sawtooth"; o.frequency.value = f;
      const lp = c.createBiquadFilter(); lp.type = "lowpass"; lp.frequency.value = 160;
      o.connect(lp).connect(g); o.start();
    }
    const src = c.createBufferSource(); src.buffer = this.noiseBuf; src.loop = true;
    const bp = c.createBiquadFilter(); bp.type = "bandpass"; bp.frequency.value = 300; bp.Q.value = 0.6;
    const ng = c.createGain(); ng.gain.value = 0.25;
    src.connect(bp).connect(ng).connect(g); src.start();
  }

  step(running) { if (this.ctx) this.noise(running ? 0.09 : 0.07, running ? 900 : 600, running ? 0.35 : 0.22); }
  shot() { if (!this.ctx) return; this.noise(0.35, 2400, 1.0); this.tone(140, 0.25, 0.8, "triangle", 0, 40); this.noise(0.9, 400, 0.25, "lowpass", 0.05); }
  click() { if (this.ctx) this.tone(1800, 0.04, 0.15, "square"); }
  reload() { if (this.ctx) { this.tone(900, 0.05, 0.12, "square"); this.tone(600, 0.06, 0.12, "square", 0.08); } }
  gem() { if (!this.ctx) return; [1046, 1318, 1568, 2093].forEach((f, i) => this.tone(f, 0.6, 0.18, "sine", i * 0.06)); }
  kill() { if (!this.ctx) return; this.tone(220, 0.9, 0.35, "sawtooth", 0, 50); this.noise(0.6, 500, 0.3); }
  growl() { if (!this.ctx) return; this.tone(70, 1.1, 0.3, "sawtooth", 0, 45); this.noise(1.0, 260, 0.35); }
  exitOpen() { if (!this.ctx) return; [392, 523, 659].forEach((f, i) => this.tone(f, 0.8, 0.2, "triangle", i * 0.12)); }
  scream() { if (!this.ctx) return; this.tone(900, 1.2, 0.5, "sawtooth", 0, 300); this.tone(1340, 1.0, 0.35, "square", 0, 500); this.noise(1.4, 3000, 0.6, "highpass"); }

  /** Called each frame: footsteps while moving, heartbeat faster the closer the nearest guard. */
  update(dt, moving, running, nearestGuard) {
    if (!this.ctx) return;
    if (moving) {
      this.stepTimer -= dt;
      if (this.stepTimer <= 0) { this.step(running); this.stepTimer = running ? 0.32 : 0.48; }
    }
    if (nearestGuard < 18) {
      this.beatTimer -= dt;
      if (this.beatTimer <= 0) {
        const k = Math.max(0, Math.min(1, 1 - nearestGuard / 18));
        this.tone(55, 0.18, 0.25 + 0.5 * k, "sine"); this.tone(48, 0.2, 0.2 + 0.4 * k, "sine", 0.16);
        this.beatTimer = 1.1 - 0.75 * k;
      }
    }
  }
}
