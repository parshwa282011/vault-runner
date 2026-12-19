# Vault Runner for the browser

A real-time version of Vault Runner: the game logic is Rust compiled to WebAssembly, and a small Rust
server hosts the page and keeps a top-10 leaderboard. Together they use all eight libraries.

```sh
./build.sh                          # client (Rust -> wasm with Emscripten) + server
./target/release/vault-server       # then open http://127.0.0.1:8080/
./target/release/vault-server --help
```

You need Rust, `brew install emscripten`, and the `wasm32-unknown-emscripten` target (build.sh adds it).
Share a map with `http://127.0.0.1:8080/?seed=1234`. Without the server, opening `static/index.html`
through any web server still plays, but scores can't be saved.

Click or tap a guard in a straight, clear line to shoot it with a gun you picked up (2 shots each,
+25 points). `/kindle/` is a turn-based edition for e-readers, and `/3d/` is a first-person horror
version (Three.js, vendored in `static/3d/vendor/`) that uses the same wasm module for its maze and
guard paths; it works with keyboard and mouse, touch, and Xbox or PlayStation controllers.

## How it plays

- Arrow keys or WASD. Hold a key to keep moving: one tile every 130 ms. A quick tap moves one tile.
- Every level is a new maze with loops in it. Grab every gem, then reach the door, which opens when the last gem is taken.
- Guards wander the maze and chase you with A* once you're within 8 steps (they turn bright and show `!`).
  They step every 400 ms on level 1, 30 ms faster each level (never faster than 180 ms), and
  another guard arrives every 25 seconds.
- Score: 10 per gem, 100 × level for each door, plus a speed bonus of up to 180 for a quick level.
- When you're caught, type a name and save the score. The server keeps the best 10.

## What runs where

| Part | Libraries |
|---|---|
| `client/` (WebAssembly) | **Playgrid** maze generation, seeded random numbers, A* for the guards · **Hostwell** tick-driven scheduler (player steps, guard steps, reinforcements), queued event bus, route cache, logger to the browser console · **Dataforge** writes the score submission · **Packetra** reads `?seed=` from the page URL |
| `server/` (native) | **Packetra** TCP listener and HTTP parsing · **Synqra** worker thread pool, mutex, atomic request counter · **Hostwell** `server.ini` + `VAULT_SERVER_*` config, console and JSON file logs, event bus, housekeeping scheduler, cached leaderboard response · **Devfoundry** command line, request timing · **Dataforge** JSON in and out, the leaderboard file · **Lockspan** server key, HMAC-signed run tokens, signed leaderboard file · **Metrikly** run ids, timestamps, UTF-8 name checks · **Playgrid** random seeds for new maps |
| `static/` | `index.html` and `game.js`: input, canvas drawing, leaderboard panel. build.sh copies `vault-client.js` and `vault_client.wasm` here. |

## Server API

| Request | Answer |
|---|---|
| `POST /api/start[?seed=N][&board=B]` | `{"token": "...", "seed": N}`: a signed token for this run |
| `GET /api/scores[?board=B]` | the top 10: `[{"name", "score", "level", "when"}]` |
| `POST /api/scores` with `{"token", "name", "score", "level"}` | `{"rank": R, "scores": [...]}`, where rank 0 means not in the top 10 |

The server rejects a score if its token is forged, expired (3 hours) or already used. It also
rejects scores above what the level allows, runs shorter than 5 seconds per level, and names that
aren't 1 to 16 characters. Scores are checked for plausibility, not replayed, so a determined
cheater could still post a believable fake score.

There are three leaderboards: `board=normal` (the default), `board=kindle` and `board=3d`. The board
is signed into the run token, so a token from one board can't post to another, and each board has
its own score cap. Any other board name gets a 400.

Data goes in `data/` (change it with `--data`): `leaderboard.json` and `leaderboard.sig`, which hold
the normal board and its HMAC (`leaderboard-kindle.*` and `leaderboard-3d.*` for the others), plus `server.key` and `server.log`. If the board is edited by hand, the
server notices and starts a fresh one. Options: `--host`, `--port`, `--static`, `--data`, `--threads`, or the
same keys under `[server]` in `server.ini`, or `VAULT_SERVER_PORT=9000` and similar.

## Running the page and the API separately

`--mode static` serves only the page, `--mode api` only `/api/*`, and `--mode all` (the default) both.
To put them on different hosts, set the API address in `static/config.js`, for example
`window.VAULT_API = "https://mini.api.example.com";`. API responses send
`Access-Control-Allow-Origin: *`, so a page on another host can call the API; change that with `--cors`.

```sh
vault-server --mode static --host 0.0.0.0 --port 8000 --data /var/lib/vault-runner/web
vault-server --mode api    --host 0.0.0.0 --port 8001 --data /var/lib/vault-runner/api
```

## Rate limits

Each visitor may save **one score every 30 seconds** and make **60 API requests a minute**. Over the
limit, the API answers `429` with `Retry-After`. Visitors are told apart by the `CF-Connecting-IP` header
when there is one (Cloudflare sets it), otherwise by their address. Change the limits with
`server.submit_every_s`, `server.api_per_minute` and `server.client_ip_header` in `server.ini`.
Anyone who can reach the API directly can send that header themselves, so with Cloudflare in front,
only allow the API port from Cloudflare.

## Notes

- The C libraries compile for the browser as they are. The one workaround is in build.sh: Emscripten
  hides functions by default, so bindgen is given `-fvisibility=default` or it finds no functions.
- The client is single-threaded (no Synqra there); the server uses the thread pool.
