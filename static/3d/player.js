// The runner: first-person movement with acceleration, running on stamina, wall collisions with
// sliding, head bob, and the camera.
import * as THREE from "./vendor/three.module.js";

const WALK = 3.4, RUN = 5.6, RADIUS = 0.35, EYE = 1.62;

export class Player {
  constructor(start) {
    this.pos = start.clone();
    this.vel = new THREE.Vector3();
    this.yaw = 0;
    this.pitch = 0;
    this.stamina = 100;
    this.running = false;
    this.moving = false;
    this.bob = 0;
  }

  update(dt, inp, world) {
    this.yaw += inp.yaw;
    this.pitch = Math.max(-1.35, Math.min(1.35, this.pitch + inp.pitch));
    const wantRun = inp.run && (inp.mx || inp.my) && this.stamina > 5;
    this.running = wantRun && (this.running || this.stamina > 15);
    this.stamina = Math.max(0, Math.min(100, this.stamina + (this.running ? -28 : 14) * dt));
    const speed = this.running ? RUN : WALK;
    // forward is -z when yaw = 0
    const sin = Math.sin(this.yaw), cos = Math.cos(this.yaw);
    const fx = -sin * inp.my + cos * inp.mx, fz = -cos * inp.my - sin * inp.mx;
    const k = Math.min(1, dt * 10); // acceleration: quick but not instant
    this.vel.x += (fx * speed - this.vel.x) * k;
    this.vel.z += (fz * speed - this.vel.z) * k;
    this.pos.x += this.vel.x * dt;
    this.pos.z += this.vel.z * dt;
    world.collide(this.pos, RADIUS);
    const v = Math.hypot(this.vel.x, this.vel.z);
    this.moving = v > 0.6;
    this.bob += v * dt * 2.2;
  }

  placeCamera(camera) {
    const amount = Math.min(1, Math.hypot(this.vel.x, this.vel.z) / RUN);
    camera.position.set(this.pos.x + Math.cos(this.bob) * 0.03 * amount, EYE + Math.abs(Math.sin(this.bob)) * 0.07 * amount, this.pos.z);
    camera.rotation.set(this.pitch, this.yaw, Math.cos(this.bob) * 0.006 * amount, "YXZ");
  }
}
