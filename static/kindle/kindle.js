// Vault Runner, Kindle edition: the same game rules as the main version, written in plain ES5 so the
// Kindle's older browser can run it (no WebAssembly, no fetch, no arrow functions). It is turn-based:
// e-ink screens redraw slowly, so nothing moves until you do.
//
// One player step is worth 130 ms of the real-time game, so guards keep the same speed relative to
// you: at level 1 they step about once every 3 of your moves, and from level 8 about every 1.4.
// Maps are generated here, so a seed gives a different maze than in the main version.
(function () {
  "use strict";

  var W = 31, H = 17, FLOOR = 0, WALL = 1;
  var PLAYER_MS = 130, CHASE_RANGE = 8;
  var SPAWN_TURNS = Math.round(25000 / PLAYER_MS);
  var API = (window.VAULT_API || "").replace(/\/$/, "");
  var DIRS = { 1: [0, -1], 2: [0, 1], 3: [-1, 0], 4: [1, 0] };

  var canvas = document.getElementById("map");
  var ctx = canvas.getContext("2d");
  var TILE = 20;
  var g = null;    // the current game
  var run = null;  // {token, seed} from the leaderboard server
  var saved = false;

  function $(id) { return document.getElementById(id); }
  function show(id, on) { $(id).className = $(id).className.replace(/\s*hidden/g, "") + (on ? "" : " hidden"); }

  // ------------------------------------------------------------------ random numbers (Park-Miller)
  function Rng(seed) { this.s = (seed % 2147483646) + 1; }
  Rng.prototype.next = function () { this.s = (this.s * 16807) % 2147483647; return this.s; };
  Rng.prototype.range = function (lo, hi) { return lo + (this.next() % (hi - lo + 1)); };

  // ------------------------------------------------------------------ map
  function walkable(x, y) { return x >= 0 && y >= 0 && x < W && y < H && g.tiles[y * W + x] === FLOOR; }
  function manhattan(a, b) { return Math.abs(a[0] - b[0]) + Math.abs(a[1] - b[1]); }
  function same(a, b) { return a[0] === b[0] && a[1] === b[1]; }

  function randomFloor() {
    for (;;) {
      var x = g.rng.range(1, W - 2), y = g.rng.range(1, H - 2);
      if (walkable(x, y)) return [x, y];
    }
  }

  function farSpot(min) {
    for (var i = 0; i < 300; i++) {
      var s = randomFloor();
      if (manhattan(s, g.player) >= min) return s;
    }
    return randomFloor();
  }

  function buildLevel() {
    var t = g.tiles, x, y, i;
    g.rng = new Rng(g.seed * 1000 + g.level);
    for (i = 0; i < W * H; i++) t[i] = WALL;
    // Depth-first maze on the odd tiles.
    var stack = [[1, 1]];
    t[1 * W + 1] = FLOOR;
    while (stack.length) {
      var top = stack[stack.length - 1], options = [];
      var steps = [[0, -2], [0, 2], [-2, 0], [2, 0]];
      for (i = 0; i < 4; i++) {
        var nx = top[0] + steps[i][0], ny = top[1] + steps[i][1];
        if (nx > 0 && ny > 0 && nx < W - 1 && ny < H - 1 && t[ny * W + nx] === WALL) options.push(steps[i]);
      }
      if (!options.length) { stack.pop(); continue; }
      var d = options[g.rng.range(0, options.length - 1)];
      t[(top[1] + d[1] / 2) * W + top[0] + d[0] / 2] = FLOOR;
      t[(top[1] + d[1]) * W + top[0] + d[0]] = FLOOR;
      stack.push([top[0] + d[0], top[1] + d[1]]);
    }
    // Knock out some walls so there are loops to escape through.
    for (y = 1; y < H - 1; y++) {
      for (x = 1; x < W - 1; x++) {
        var across = walkable(x - 1, y) && walkable(x + 1, y), down = walkable(x, y - 1) && walkable(x, y + 1);
        if (t[y * W + x] === WALL && (across !== down) && g.rng.range(0, 99) < 14) t[y * W + x] = FLOOR;
      }
    }
    g.player = [1, 1];
    g.exit = [W - 2, H - 2];
    g.gems = [];
    g.gemsTotal = 5 + g.level;
    while (g.gems.length < g.gemsTotal) {
      var s = randomFloor(), taken = same(s, g.player) || same(s, g.exit);
      for (i = 0; i < g.gems.length; i++) if (same(s, g.gems[i])) taken = true;
      if (!taken) g.gems.push(s);
    }
    g.guards = [];
    for (i = 0; i < Math.min(8, 1 + g.level); i++) g.guards.push({ pos: farSpot(14), waypoint: null, chasing: false });
    g.guardMs = Math.max(180, 400 - 30 * (g.level - 1));
    g.guardCredit = 0;
    g.levelTurns = 0;
  }

  // First step of a shortest path from `from` to `to` (breadth-first search), or `from` if none.
  function stepTowards(from, to) {
    if (same(from, to)) return from;
    var prev = {}, queue = [from], key = function (p) { return p[0] + "," + p[1]; };
    prev[key(from)] = null;
    while (queue.length) {
      var cur = queue.shift();
      if (same(cur, to)) {
        while (prev[key(cur)] && !same(prev[key(cur)], from)) cur = prev[key(cur)];
        return cur;
      }
      for (var d = 1; d <= 4; d++) {
        var n = [cur[0] + DIRS[d][0], cur[1] + DIRS[d][1]];
        if (walkable(n[0], n[1]) && !(key(n) in prev)) { prev[key(n)] = cur; queue.push(n); }
      }
    }
    return from;
  }

  // ------------------------------------------------------------------ turns
  function caught() {
    for (var i = 0; i < g.guards.length; i++) if (same(g.guards[i].pos, g.player)) return true;
    return false;
  }

  function guardsStep() {
    for (var i = 0; i < g.guards.length; i++) {
      var gd = g.guards[i], chasing = manhattan(gd.pos, g.player) <= CHASE_RANGE, target;
      if (chasing) {
        target = g.player;
      } else {
        if (!gd.waypoint || same(gd.waypoint, gd.pos)) gd.waypoint = randomFloor();
        target = gd.waypoint;
      }
      gd.pos = stepTowards(gd.pos, target);
      gd.chasing = chasing;
    }
  }

  // dir: 1 up, 2 down, 3 left, 4 right, 0 wait. Bumping into a wall costs nothing.
  function act(dir) {
    if (!g || g.over) return;
    if (dir) {
      var to = [g.player[0] + DIRS[dir][0], g.player[1] + DIRS[dir][1]];
      if (!walkable(to[0], to[1])) return;
      g.player = to;
      for (var i = 0; i < g.gems.length; i++) {
        if (same(g.gems[i], to)) { g.gems.splice(i, 1); g.score += 10; break; }
      }
      if (caught()) return finish();
      if (same(to, g.exit) && !g.gems.length) {
        var seconds = Math.floor(g.levelTurns * PLAYER_MS / 1000);
        g.score += 100 * g.level + 2 * Math.max(0, 90 - seconds);
        g.level += 1;
        buildLevel();
        $("status").innerHTML = "Level " + (g.level - 1) + " cleared!";
        return draw();
      }
    }
    g.turn += 1;
    g.levelTurns += 1;
    g.guardCredit += PLAYER_MS / g.guardMs;
    while (g.guardCredit >= 1) {
      g.guardCredit -= 1;
      guardsStep();
      if (caught()) return finish();
    }
    if (g.turn % SPAWN_TURNS === 0 && g.guards.length < 12) {
      g.guards.push({ pos: farSpot(12), waypoint: null, chasing: false });
      $("status").innerHTML = "A guard arrived!";
    } else {
      $("status").innerHTML = "";
    }
    draw();
  }

  function finish() {
    g.over = true;
    draw();
    $("final").innerHTML = g.score;
    $("summary").innerHTML = "Level " + g.level + ", " + (g.gemsTotal - g.gems.length) + " of " + g.gemsTotal +
      " gems on this floor. Map #" + g.seed + ".";
    var canSave = !!run;
    $("save").disabled = !canSave;
    $("msg").innerHTML = canSave ? "" : "Leaderboard offline: this score can't be saved.";
    try { $("name").value = localStorage.getItem("vault-name") || ""; } catch (e) { /* no storage */ }
    show("over", true);
  }

  // ------------------------------------------------------------------ drawing (black and white)
  function draw() {
    var x, y, i, T = TILE;
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, W * T, H * T);
    ctx.fillStyle = "#000";
    for (y = 0; y < H; y++) for (x = 0; x < W; x++) if (g.tiles[y * W + x] === WALL) ctx.fillRect(x * T, y * T, T, T);
    // exit: an outlined door, filled in once it is open
    var ex = g.exit[0] * T, ey = g.exit[1] * T;
    ctx.lineWidth = 2;
    ctx.strokeStyle = "#000";
    ctx.strokeRect(ex + 3, ey + 2, T - 6, T - 4);
    if (!g.gems.length) { ctx.fillRect(ex + 3, ey + 2, T - 6, T - 4); }
    else { ctx.beginPath(); ctx.moveTo(ex + 3, ey + 2); ctx.lineTo(ex + T - 3, ey + T - 2); ctx.stroke(); }
    // gems: diamonds
    ctx.lineWidth = 2;
    for (i = 0; i < g.gems.length; i++) {
      var cx = g.gems[i][0] * T + T / 2, cy = g.gems[i][1] * T + T / 2, r = T * 0.3;
      ctx.beginPath();
      ctx.moveTo(cx, cy - r); ctx.lineTo(cx + r, cy); ctx.lineTo(cx, cy + r); ctx.lineTo(cx - r, cy); ctx.closePath();
      ctx.stroke();
    }
    // guards: squares, solid black with a "!" when chasing, grey when patrolling
    for (i = 0; i < g.guards.length; i++) {
      var gd = g.guards[i], gx = gd.pos[0] * T, gy = gd.pos[1] * T;
      ctx.fillStyle = gd.chasing ? "#000" : "#888";
      ctx.fillRect(gx + 3, gy + 3, T - 6, T - 6);
      if (gd.chasing) {
        ctx.fillStyle = "#fff";
        ctx.font = "bold " + Math.floor(T * 0.6) + "px sans-serif";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText("!", gx + T / 2, gy + T / 2 + 1);
      }
    }
    // player: a black ring with a dot
    var px = g.player[0] * T + T / 2, py = g.player[1] * T + T / 2;
    ctx.fillStyle = "#000";
    ctx.beginPath(); ctx.arc(px, py, T * 0.4, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = "#fff";
    ctx.beginPath(); ctx.arc(px, py, T * 0.22, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = "#000";
    ctx.beginPath(); ctx.arc(px, py, T * 0.1, 0, Math.PI * 2); ctx.fill();
    if (g.over) {
      ctx.lineWidth = 4;
      ctx.beginPath();
      ctx.moveTo(px - T / 2, py - T / 2); ctx.lineTo(px + T / 2, py + T / 2);
      ctx.moveTo(px + T / 2, py - T / 2); ctx.lineTo(px - T / 2, py + T / 2);
      ctx.stroke();
    }
    $("level").innerHTML = g.level;
    $("score").innerHTML = g.score;
    $("gems").innerHTML = (g.gemsTotal - g.gems.length) + "/" + g.gemsTotal;
    $("guards").innerHTML = g.guards.length;
  }

  function resize() {
    var width = Math.min(document.documentElement.clientWidth || window.innerWidth || 640, 960) - 24;
    TILE = Math.max(10, Math.floor(width / W));
    canvas.width = W * TILE;
    canvas.height = H * TILE;
    if (g) draw();
  }

  // ------------------------------------------------------------------ leaderboard (XMLHttpRequest)
  function api(method, path, body, done) {
    var x = new XMLHttpRequest();
    x.open(method, API + path, true);
    if (body) x.setRequestHeader("Content-Type", "application/json");
    x.onreadystatechange = function () {
      if (x.readyState !== 4) return;
      var data = null;
      try { data = JSON.parse(x.responseText); } catch (e) { /* not JSON */ }
      if (x.status >= 200 && x.status < 300) done(null, data);
      else done((data && data.error) || "the leaderboard is not reachable", null);
    };
    x.send(body || null);
  }

  function escapeHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  }

  function showBoard(scores, highlight) {
    if (!scores || !scores.length) { $("board").innerHTML = "<li>No scores yet. Be the first!</li>"; return; }
    var html = "";
    for (var i = 0; i < scores.length; i++) {
      var s = scores[i], line = escapeHtml(s.name) + " &mdash; " + s.score + " (level " + s.level + ")";
      html += "<li>" + (highlight === i + 1 ? "<b>" + line + "</b>" : line) + "</li>";
    }
    $("board").innerHTML = html;
  }

  function loadBoard() {
    api("GET", "/api/scores?board=kindle", null, function (err, data) {
      if (err) $("board").innerHTML = "<li>Leaderboard offline.</li>";
      else showBoard(data);
    });
  }

  function save() {
    var name = $("name").value.replace(/^\s+|\s+$/g, "");
    if (!name) { $("msg").innerHTML = "Type a name first."; return; }
    if (saved || !run) return;
    try { localStorage.setItem("vault-name", name); } catch (e) { /* no storage */ }
    $("save").disabled = true;
    var body = JSON.stringify({ token: run.token, name: name, score: g.score, level: g.level });
    api("POST", "/api/scores", body, function (err, data) {
      if (err) { $("msg").innerHTML = escapeHtml(err); $("save").disabled = false; return; }
      saved = true;
      showBoard(data.scores, data.rank);
      $("msg").innerHTML = data.rank ? "Saved: you're #" + data.rank + "!" : "Saved, but it's not in the top 10 this time.";
    });
  }

  // ------------------------------------------------------------------ game flow
  function wantedSeed() {
    var m = /[?&]seed=(\d{1,6})(&|$)/.exec(location.search);
    var n = m ? parseInt(m[1], 10) : 0;
    return n >= 1 && n <= 999999 ? n : 0;
  }

  function begin(seed) {
    g = { seed: seed, level: 1, score: 0, turn: 0, over: false, tiles: [] };
    for (var i = 0; i < W * H; i++) g.tiles.push(WALL);
    buildLevel();
    saved = false;
    show("start", false);
    show("over", false);
    $("status").innerHTML = "Map #" + seed;
    draw();
  }

  function start() {
    var wanted = wantedSeed();
    $("play").disabled = true;
    api("POST", "/api/start?board=kindle" + (wanted ? "&seed=" + wanted : ""), "", function (err, data) {
      $("play").disabled = false;
      run = err ? null : data;
      begin(run ? run.seed : (wanted || 1 + Math.floor(Math.random() * 999999)));
    });
  }

  var KEYS = { 37: 3, 38: 1, 39: 4, 40: 2, 65: 3, 87: 1, 68: 4, 83: 2, 32: 0 };
  document.onkeydown = function (e) {
    e = e || window.event;
    if (document.activeElement === $("name")) { if (e.keyCode === 13) save(); return; }
    var code = e.keyCode;
    if (code in KEYS && g && !g.over) { act(KEYS[code]); if (e.preventDefault) e.preventDefault(); return false; }
    if (code === 13 && (!g || g.over)) start();
  };

  var buttons = document.getElementById("pad").getElementsByTagName("button");
  for (var b = 0; b < buttons.length; b++) {
    buttons[b].onclick = (function (dir) { return function () { act(dir); }; })(parseInt(buttons[b].getAttribute("data-dir"), 10));
  }

  // Tapping the map moves one tile towards the tap (the larger of the two distances wins).
  canvas.onclick = function (e) {
    if (!g || g.over) return;
    var rect = canvas.getBoundingClientRect();
    var tx = (e.clientX - rect.left) / (rect.width / W) - (g.player[0] + 0.5);
    var ty = (e.clientY - rect.top) / (rect.height / H) - (g.player[1] + 0.5);
    if (Math.abs(tx) < 0.5 && Math.abs(ty) < 0.5) return act(0);
    act(Math.abs(tx) > Math.abs(ty) ? (tx < 0 ? 3 : 4) : (ty < 0 ? 1 : 2));
  };

  $("play").onclick = start;
  $("again").onclick = start;
  $("save").onclick = save;
  window.onresize = resize;
  window.vaultKindle = function () { return g; }; // for tests
  resize();
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  loadBoard();
}());
