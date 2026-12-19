//! Vault Runner web server: serves the game page and keeps the top-10 leaderboard.
//!
//!     cargo run --release -p vault-server -- --port 8080
//!
//! Endpoints:
//!   GET  /              the game (files from --static)
//!   POST /api/start     {"token": "...", "seed": N}   (optional ?seed=N to replay a map)
//!   GET  /api/scores    [{"name": ..., "score": ..., "level": ..., "when": ...}, ...] (top 10)
//!   POST /api/scores    {"token", "name", "score", "level"} -> {"rank": R, "scores": [...]}
//!
//! There are three separate top-10 lists: `?board=normal` (the default), `?board=kindle` and
//! `?board=3d`, on GET /api/scores and POST /api/start. A run's token is signed for its board, so a
//! score always lands on the board the run was started for.
//!
//! `--mode static` serves only the page, `--mode api` only /api/* (with CORS so a page on another
//! host can call it), `--mode all` both. Each visitor (by IP; behind Cloudflare the
//! CF-Connecting-IP header) may save one score per 30 s and make 60 API requests a minute.
//!
//! Libraries used:
//!   Packetra    TCP listener, HTTP request parsing, query strings
//!   Synqra      thread pool for connections, mutex for shared state, atomic request counter
//!   Hostwell    config (server.ini + VAULT_* env), logging (console + JSON file), event bus,
//!               scheduler for housekeeping, cache for the leaderboard response, clocks
//!   Devfoundry  command line and per-request timing
//!   Dataforge   JSON requests, responses and the leaderboard file
//!   Lockspan    random server key, HMAC-signed run tokens and leaderboard file
//!   Metrikly    run ids (UUID v4), RFC 3339 timestamps, UTF-8 name validation
//!   Playgrid    seeded random numbers for new maps

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;

use dataforge as df;
use devfoundry as dv;
use hostwell as hw;
use lockspan as ls;
use metrikly as mk;
use packetra as pk;
use playgrid as pg;
use synqra as sq;

const TOKEN_LIFETIME_MS: u64 = 3 * 60 * 60 * 1000;
const MAX_BODY: usize = 8 * 1024;
const MAX_NAME_CHARS: usize = 16;

fn cs(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("no NUL")
}

fn fail(what: &str) -> ! {
    eprintln!("vault-server: {what}");
    std::process::exit(1);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// --------------------------------------------------------------------------- shared state
#[derive(Clone)]
struct Entry {
    name: String,
    score: i64,
    level: i64,
    seed: i64,
    when: String,
}

/// Which top-10 list a run belongs to; each has its own file and score cap.
#[derive(Clone, Copy, PartialEq)]
enum Board {
    Normal,
    Kindle,
    ThreeD,
}

const BOARDS: [Board; 3] = [Board::Normal, Board::Kindle, Board::ThreeD];

impl Board {
    /// `?board=` from a query string: missing means normal; an unknown name is an error.
    fn from_query(query: &str) -> Option<Board> {
        match query_value(query, "board").as_deref() {
            None | Some("") | Some("normal") => Some(Board::Normal),
            Some("kindle") => Some(Board::Kindle),
            Some("3d") => Some(Board::ThreeD),
            Some(_) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Board::Normal => "normal",
            Board::Kindle => "kindle",
            Board::ThreeD => "3d",
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    /// The leaderboard file name without extension (the normal board keeps its original name).
    fn file_stem(self) -> String {
        match self {
            Board::Normal => "leaderboard".into(),
            other => format!("leaderboard-{}", other.name()),
        }
    }

    fn cache_key(self) -> String {
        format!("GET /api/scores?board={}", self.name())
    }

    /// Most points a run could score by `level` on this board: gems, kills (25 each), exit bonus
    /// and speed bonus, level by level.
    fn max_score(self, level: i64) -> i64 {
        (1..=level)
            .map(|l| match self {
                Board::Normal => (5 + l) * 10 + 25 * 12 + 100 * l + 180,
                Board::Kindle => (5 + l) * 10 + 100 * l + 180,
                Board::ThreeD => (5 + l) * 10 + 25 * (1 + l).min(8) + 100 * l + 240,
            })
            .sum()
    }
}

struct Run {
    board: Board,
    seed: u32,
    issued_ms: u64,
    used: bool,
}

/// Per-visitor token buckets (Packetra): score submissions and API requests in general.
struct Limits {
    submit: pk::pk_rate_limiter,
    api: pk::pk_rate_limiter,
}

struct State {
    /// One top-10 list per board, indexed by `Board::index`.
    scores: [Vec<Entry>; 3],
    runs: HashMap<String, Run>,
    limits: HashMap<String, Limits>,
    rng: pg::pg_rng,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    All,
    Static,
    Api,
}

struct Policy {
    mode: Mode,
    cors_origin: String,
    ip_header: String,
    submit_every_s: f64,
    api_per_minute: f64,
}

struct Server {
    lock: *mut sq::sq_mutex,
    state: UnsafeCell<State>,
    requests: Box<sq::sq_atomic_i64>,
    log: *mut hw::hw_logger,
    cache: *mut hw::hw_cache,
    bus: *mut hw::hw_event_bus,
    score_event: hw::hw_event_type,
    key: [u8; 32],
    static_dir: PathBuf,
    data_dir: PathBuf,
    policy: Policy,
}

// The raw pointers are thread-safe Hostwell/Synqra objects; `state` is only touched under `lock`.
unsafe impl Sync for Server {}
unsafe impl Send for Server {}

impl Server {
    fn locked<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        unsafe {
            sq::sq_mutex_lock(self.lock);
            let result = f(&mut *self.state.get());
            sq::sq_mutex_unlock(self.lock);
            result
        }
    }

    fn log(&self, level: hw::hw_log_level, message: &str, fields: &[(&str, String)]) {
        let strings: Vec<(CString, CString)> = fields.iter().map(|(k, v)| (cs(k), cs(v))).collect();
        let items: Vec<hw::hw_log_field> = strings.iter().map(|(k, v)| unsafe { hw::hw_log_str(k.as_ptr(), v.as_ptr()) }).collect();
        let message = cs(message);
        unsafe {
            let _ = hw::hw_log(self.log, level, message.as_ptr(), items.as_ptr(), items.len());
        }
    }

    fn hmac(&self, data: &[u8]) -> [u8; 32] {
        let mut tag = [0u8; 32];
        unsafe {
            let _ = ls::ls_hmac_sha256_compute(self.key.as_ptr().cast(), self.key.len(), data.as_ptr().cast(), data.len(), tag.as_mut_ptr());
        }
        tag
    }

    fn token_tag(&self, run: &str, seed: u32, issued_ms: u64, board: Board) -> [u8; 32] {
        self.hmac(format!("{run}|{seed}|{issued_ms}|{}", board.name()).as_bytes())
    }
}

/// Takes a token for `ip`; Err(seconds to wait) when the visitor is over the limit.
fn rate_limit(server: &Server, ip: &str, submit: bool) -> Result<(), u32> {
    let now = now_ms() as i64;
    let p = &server.policy;
    server.locked(|state| {
        let limits = state.limits.entry(ip.to_string()).or_insert_with(|| unsafe {
            let mut l = Limits { submit: pk::pk_rate_limiter::default(), api: pk::pk_rate_limiter::default() };
            let _ = pk::pk_rate_limiter_init(&mut l.submit, 1.0 / p.submit_every_s, 1.0, now);
            let _ = pk::pk_rate_limiter_init(&mut l.api, p.api_per_minute / 60.0, p.api_per_minute, now);
            l
        });
        let bucket = if submit { &mut limits.submit } else { &mut limits.api };
        unsafe {
            if pk::pk_rate_limiter_try_at(bucket, 1.0, now) {
                Ok(())
            } else {
                Err(pk::pk_rate_limiter_wait_ms_at(bucket, 1.0, now).div_ceil(1000).max(1))
            }
        }
    })
}

fn now_ms() -> u64 {
    unsafe { hw::hw_clock_wall_ms() }
}

fn run_id() -> String {
    unsafe {
        let mut uuid: mk::mk_uuid = std::mem::zeroed();
        if mk::mk_uuid_v4(&mut uuid) != mk::MK_OK {
            fail("mk_uuid_v4 failed");
        }
        let mut text = [0 as c_char; 37];
        let _ = mk::mk_uuid_format(&uuid, text.as_mut_ptr());
        CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
    }
}

fn now_rfc3339() -> String {
    unsafe {
        let mut stamp: mk::mk_timestamp = std::mem::zeroed();
        let mut when: mk::mk_datetime = std::mem::zeroed();
        let mut text = [0 as c_char; 64];
        if mk::mk_time_now(&mut stamp) != mk::MK_OK
            || mk::mk_datetime_from_timestamp(stamp, 0, &mut when) != mk::MK_OK
            || mk::mk_datetime_format_rfc3339(&when, text.as_mut_ptr(), text.len(), ptr::null_mut()) != mk::MK_OK
        {
            return String::new();
        }
        let full = CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned();
        full.split('.').next().map_or(full.clone(), |s| format!("{s}Z")) // whole seconds are enough
    }
}

/// 1 to 16 characters of valid UTF-8 with no control characters, spaces trimmed.
fn clean_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    unsafe {
        if !mk::mk_utf8_validate(name.as_ptr().cast(), name.len(), ptr::null_mut()) {
            return None;
        }
        let mut count = 0usize;
        if mk::mk_utf8_count(name.as_ptr().cast(), name.len(), &mut count) != mk::MK_OK || count == 0 || count > MAX_NAME_CHARS {
            return None;
        }
    }
    (!name.chars().any(char::is_control)).then(|| name.to_string())
}

// --------------------------------------------------------------------------- JSON (Dataforge)
enum Json<'a> {
    Str(&'a str),
    Int(i64),
}

unsafe extern "C" fn collect(user_data: *mut c_void, data: *const c_void, size: usize) -> df::df_status {
    (*(user_data as *mut Vec<u8>)).extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), size));
    df::DF_OK
}

/// Writes JSON with Dataforge: `build` gets the writer.
fn write_json(indent: u32, build: impl FnOnce(*mut df::df_json_writer)) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    unsafe {
        let options = df::df_json_write_options { indent, ..Default::default() };
        let mut w = ptr::null_mut();
        if df::df_json_writer_create(&options, Some(collect), (&mut out as *mut Vec<u8>).cast(), &mut w) != df::DF_OK {
            return b"null".to_vec();
        }
        build(w);
        let _ = df::df_json_writer_finish(w);
        df::df_json_writer_free(w);
    }
    out
}

unsafe fn write_object(w: *mut df::df_json_writer, fields: &[(&str, Json)]) {
    let _ = df::df_json_writer_begin_object(w);
    for (key, value) in fields {
        let _ = df::df_json_writer_key(w, key.as_ptr().cast(), key.len());
        let _ = match value {
            Json::Str(text) => df::df_json_writer_string(w, text.as_ptr().cast(), text.len()),
            Json::Int(number) => df::df_json_writer_int64(w, *number),
        };
    }
    let _ = df::df_json_writer_end_object(w);
}

unsafe fn write_scores(w: *mut df::df_json_writer, scores: &[Entry], with_seed: bool) {
    let _ = df::df_json_writer_begin_array(w);
    for e in scores {
        let mut fields = vec![("name", Json::Str(&e.name)), ("score", Json::Int(e.score)), ("level", Json::Int(e.level)), ("when", Json::Str(&e.when))];
        if with_seed {
            fields.push(("seed", Json::Int(e.seed)));
        }
        write_object(w, &fields);
    }
    let _ = df::df_json_writer_end_array(w);
}

/// A parsed JSON document; read fields with `text` and `int`.
struct Doc(*mut df::df_json_doc);

impl Doc {
    fn parse(data: &[u8]) -> Option<Doc> {
        let mut doc = ptr::null_mut();
        let mut error = df::df_json_error::default();
        unsafe { (df::df_json_parse(data.as_ptr().cast(), data.len(), ptr::null(), &mut doc, &mut error) == df::DF_OK).then_some(Doc(doc)) }
    }

    fn root(&self) -> *const df::df_json {
        unsafe { df::df_json_doc_root(self.0) }
    }
}

impl Drop for Doc {
    fn drop(&mut self) {
        unsafe { df::df_json_doc_free(self.0) };
    }
}

fn field_text(object: *const df::df_json, key: &str) -> Option<String> {
    let key = cs(key);
    let (mut out, mut length): (*const c_char, usize) = (ptr::null(), 0);
    unsafe {
        if df::df_json_get_string(df::df_json_object_get(object, key.as_ptr()), &mut out, &mut length) != df::DF_OK {
            return None;
        }
        Some(String::from_utf8_lossy(std::slice::from_raw_parts(out.cast::<u8>(), length)).into_owned())
    }
}

fn field_int(object: *const df::df_json, key: &str) -> Option<i64> {
    let key = cs(key);
    let mut value = 0i64;
    unsafe { (df::df_json_get_int64(df::df_json_object_get(object, key.as_ptr()), &mut value) == df::DF_OK).then_some(value) }
}

// --------------------------------------------------------------------------- leaderboard file
fn load_scores(server: &Server, board: Board) -> Vec<Entry> {
    let stem = board.file_stem();
    let file = server.data_dir.join(format!("{stem}.json"));
    let Ok(data) = std::fs::read(&file) else { return Vec::new() };
    let tag = std::fs::read(server.data_dir.join(format!("{stem}.sig"))).unwrap_or_default();
    let good = tag.len() == 32 && unsafe { ls::ls_ct_equal(server.hmac(&data).as_ptr().cast(), tag.as_ptr().cast(), 32) };
    if !good {
        server.log(hw::HW_LOG_WARN, "leaderboard signature mismatch: starting a fresh table", &[("file", file.display().to_string())]);
        return Vec::new();
    }
    let Some(doc) = Doc::parse(&data) else { return Vec::new() };
    let root = doc.root();
    let mut scores = Vec::new();
    for i in 0..unsafe { df::df_json_size(root) } {
        let e = unsafe { df::df_json_array_get(root, i) };
        if let (Some(name), Some(score)) = (field_text(e, "name"), field_int(e, "score")) {
            scores.push(Entry {
                name,
                score,
                level: field_int(e, "level").unwrap_or(1),
                seed: field_int(e, "seed").unwrap_or(0),
                when: field_text(e, "when").unwrap_or_default(),
            });
        }
    }
    scores
}

fn save_scores(server: &Server, board: Board, scores: &[Entry]) {
    let stem = board.file_stem();
    let mut data = write_json(2, |w| unsafe { write_scores(w, scores, true) });
    data.push(b'\n');
    let tag = server.hmac(&data);
    let dir = &server.data_dir;
    if std::fs::write(dir.join(format!("{stem}.json")), &data).is_err() || std::fs::write(dir.join(format!("{stem}.sig")), tag).is_err() {
        server.log(hw::HW_LOG_ERROR, "could not save the leaderboard", &[("dir", dir.display().to_string())]);
    }
}

/// The server key: 32 random bytes kept in data/server.key, made on first start.
fn load_key(dir: &Path) -> [u8; 32] {
    let file = dir.join("server.key");
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice()) {
            return key;
        }
    }
    let mut key = [0u8; 32];
    unsafe {
        if ls::ls_random_bytes(key.as_mut_ptr().cast(), key.len()) != ls::LS_OK {
            fail("no random bytes");
        }
    }
    if std::fs::write(&file, key).is_err() {
        fail(&format!("cannot write {}", file.display()));
    }
    key
}

// --------------------------------------------------------------------------- HTTP
struct Response {
    status: i32,
    content_type: &'static str,
    body: Vec<u8>,
    extra: String,
}

fn json_response(status: i32, body: Vec<u8>) -> Response {
    Response { status, content_type: "application/json", body, extra: String::new() }
}

fn error(status: i32, message: &str) -> Response {
    json_response(status, write_json(0, |w| unsafe { write_object(w, &[("error", Json::Str(message))]) }))
}

fn scores_body(server: &Server, board: Board) -> Vec<u8> {
    unsafe {
        let mut buffer = vec![0u8; 16 * 1024];
        let mut size = 0usize;
        let key = board.cache_key();
        let key = key.as_bytes();
        let hit = server.locked(|_| {
            hw::hw_cache_get(server.cache, key.as_ptr().cast(), key.len(), buffer.as_mut_ptr().cast(), buffer.len(), &mut size) == hw::HW_OK
        });
        if hit {
            buffer.truncate(size);
            return buffer;
        }
        let body = server.locked(|state| write_json(0, |w| write_scores(w, &state.scores[board.index()], false)));
        server.locked(|_| hw::hw_cache_put(server.cache, key.as_ptr().cast(), key.len(), body.as_ptr().cast(), body.len(), 0));
        body
    }
}

fn start_run(server: &Server, query: &str) -> Response {
    let Some(board) = Board::from_query(query) else { return error(400, "unknown board") };
    let wanted = query_value(query, "seed").and_then(|s| s.parse::<u32>().ok()).filter(|s| (1..=999_999).contains(s));
    let run = run_id();
    let issued_ms = now_ms();
    let seed = server.locked(|state| {
        let seed = wanted.unwrap_or_else(|| unsafe { pg::pg_rng_range(&mut state.rng, 1, 999_999) } as u32);
        state.runs.insert(run.clone(), Run { board, seed, issued_ms, used: false });
        seed
    });
    let token = format!("{run}.{}", hex(&server.token_tag(&run, seed, issued_ms, board)));
    server.log(hw::HW_LOG_INFO, "run started", &[("run", run), ("seed", seed.to_string()), ("board", board.name().into())]);
    json_response(200, write_json(0, |w| unsafe { write_object(w, &[("token", Json::Str(&token)), ("seed", Json::Int(seed.into()))]) }))
}

fn submit_score(server: &Server, body: &[u8]) -> Response {
    let Some(doc) = Doc::parse(body) else { return error(400, "body is not JSON") };
    let root = doc.root();
    let (Some(token), Some(raw_name), Some(score), Some(level)) =
        (field_text(root, "token"), field_text(root, "name"), field_int(root, "score"), field_int(root, "level"))
    else {
        return error(400, "need token, name, score and level");
    };
    let Some(name) = clean_name(&raw_name) else { return error(400, "name must be 1 to 16 characters") };
    let Some((run, tag_hex)) = token.split_once('.') else { return error(400, "bad token") };
    if !(1..=99).contains(&level) || score < 0 {
        return error(400, "score is not possible");
    }
    let now = now_ms();
    let checked = server.locked(|state| {
        let Some(r) = state.runs.get_mut(run) else { return Err("unknown or expired token") };
        let tag = hex(&server.token_tag(run, r.seed, r.issued_ms, r.board));
        let same = tag.len() == tag_hex.len() && unsafe { ls::ls_ct_equal(tag.as_ptr().cast(), tag_hex.as_ptr().cast(), tag.len()) };
        if !same {
            return Err("bad token");
        }
        if r.used {
            return Err("this run was already submitted");
        }
        if score > r.board.max_score(level) {
            return Err("score is not possible");
        }
        if now.saturating_sub(r.issued_ms) < (level as u64) * 5_000 {
            return Err("that was too fast");
        }
        r.used = true;
        let board = r.board;
        let entry = Entry { name: name.clone(), score, level, seed: r.seed.into(), when: now_rfc3339() };
        let scores = &mut state.scores[board.index()];
        scores.push(entry);
        scores.sort_by_key(|e| -e.score); // stable: earlier scores win ties
        scores.truncate(10);
        let rank = scores.iter().position(|e| e.name == name && e.score == score && e.level == level).map_or(0, |i| i + 1);
        save_scores(server, board, scores);
        Ok((rank, board, scores.clone()))
    });
    let (rank, board, scores) = match checked {
        Ok(found) => found,
        Err(message) => return error(400, message),
    };
    let payload = cs(&format!("{} {name} {score}", board.name()));
    unsafe {
        let bytes = payload.as_bytes_with_nul();
        let _ = hw::hw_event_bus_dispatch(server.bus, server.score_event, bytes.as_ptr().cast(), bytes.len(), ptr::null_mut());
    }
    json_response(
        200,
        write_json(0, |w| unsafe {
            let _ = df::df_json_writer_begin_object(w);
            let _ = df::df_json_writer_key(w, "rank".as_ptr().cast(), 4);
            let _ = df::df_json_writer_int64(w, rank as i64);
            let _ = df::df_json_writer_key(w, "scores".as_ptr().cast(), 6);
            write_scores(w, &scores, false);
            let _ = df::df_json_writer_end_object(w);
        }),
    )
}

fn query_value(query: &str, key: &str) -> Option<String> {
    let key = cs(key);
    let mut out = [0 as c_char; 64];
    let mut written = 0usize;
    unsafe {
        if pk::pk_query_get(query.as_ptr().cast(), query.len(), key.as_ptr(), out.as_mut_ptr(), out.len(), &mut written) != pk::PK_OK {
            return None;
        }
        Some(String::from_utf8_lossy(std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), written)).into_owned())
    }
}

fn static_file(server: &Server, path: &str, query: &str) -> Response {
    // A folder path ("/kindle/") serves that folder's index.html.
    let folder_index = format!("{}index.html", path.trim_start_matches('/'));
    let relative = if path.ends_with('/') { folder_index.as_str() } else { path.trim_start_matches('/') };
    if relative.split('/').any(|part| part.is_empty() || part.starts_with('.')) {
        return error(404, "not found");
    }
    if server.static_dir.join(relative).is_dir() {
        // "/kindle" -> "/kindle/" so the page's relative links resolve inside the folder.
        let to = if query.is_empty() { format!("{path}/") } else { format!("{path}/?{query}") };
        return Response { status: 308, content_type: "text/plain; charset=utf-8", body: Vec::new(), extra: format!("Location: {to}\r\n") };
    }
    let content_type = match relative.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    };
    match std::fs::read(server.static_dir.join(relative)) {
        Ok(body) => Response { status: 200, content_type, body, extra: String::new() },
        Err(_) => error(404, "not found"),
    }
}

fn route(server: &Server, ip: &str, method: &str, target: &str, body: &[u8]) -> Response {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mode = server.policy.mode;
    if path.starts_with("/api/") {
        if mode == Mode::Static {
            return error(404, "not found");
        }
        if method == "OPTIONS" {
            // CORS preflight: the page may live on another host.
            let mut r = json_response(204, Vec::new());
            r.extra = "Access-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Max-Age: 86400\r\n".into();
            return r;
        }
        let submit = method == "POST" && path == "/api/scores";
        if let Err(wait) = rate_limit(server, ip, false).and_then(|()| if submit { rate_limit(server, ip, true) } else { Ok(()) }) {
            let what = if submit { "one score per 30 seconds" } else { "too many requests" };
            let mut r = error(429, &format!("{what}: try again in {wait} s"));
            r.extra = format!("Retry-After: {wait}\r\n");
            return r;
        }
        return match (method, path) {
            ("GET", "/api/scores") => match Board::from_query(query) {
                Some(board) => json_response(200, scores_body(server, board)),
                None => error(400, "unknown board"),
            },
            ("POST", "/api/scores") => submit_score(server, body),
            ("POST", "/api/start") => start_run(server, query),
            _ => error(405, "method not allowed"),
        };
    }
    match (mode, method) {
        (Mode::Api, _) => error(404, "not found"),
        (_, "GET" | "HEAD") => static_file(server, path, query),
        _ => error(405, "method not allowed"),
    }
}

/// The visitor's address: the proxy header (CF-Connecting-IP by default) if present, else the peer.
unsafe fn client_ip(server: &Server, headers: *mut pk::pk_http_headers, peer: &pk::pk_address) -> String {
    if !server.policy.ip_header.is_empty() {
        let name = cs(&server.policy.ip_header);
        let value = pk::pk_http_headers_get(headers, name.as_ptr());
        if !value.is_null() {
            let text = CStr::from_ptr(value).to_string_lossy();
            let first = text.split(',').next().unwrap_or("").trim();
            if !first.is_empty() && first.len() <= 64 {
                return first.to_string();
            }
        }
    }
    let mut out = [0 as c_char; 80];
    let mut written = 0usize;
    if pk::pk_address_format(peer, false, out.as_mut_ptr(), out.len(), &mut written) != pk::PK_OK {
        return "unknown".into();
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), written)).into_owned()
}

/// Reads one request, answers it and closes the connection.
unsafe fn handle(server: &Server, socket: *mut pk::pk_socket, peer: &pk::pk_address) {
    let mut timer = dv::dv_timer::default();
    dv::dv_timer_start(&mut timer);
    let _ = sq::sq_atomic_i64_fetch_add(&*server.requests as *const _ as *mut _, 1);
    let mut headers = ptr::null_mut();
    if pk::pk_http_headers_create(&mut headers) != pk::PK_OK {
        pk::pk_socket_close(socket);
        return;
    }
    let mut data: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut head = pk::pk_http_request_head::default();
    let mut head_length = 0usize;
    let response = loop {
        let status = pk::pk_http_parse_request_head(data.as_ptr().cast(), data.len(), 16 * 1024, &mut head, headers, &mut head_length);
        if status == pk::PK_OK {
            break None;
        }
        if status != pk::PK_ERROR_WOULD_BLOCK {
            break Some(error(400, "bad request"));
        }
        let mut received = 0usize;
        if pk::pk_socket_read(socket, chunk.as_mut_ptr().cast(), chunk.len(), 5000, &mut received) != pk::PK_OK || received == 0 {
            pk::pk_http_headers_free(headers);
            pk::pk_socket_close(socket);
            return;
        }
        data.extend_from_slice(&chunk[..received]);
    };
    let span = |s: pk::pk_span| String::from_utf8_lossy(std::slice::from_raw_parts(s.data.cast::<u8>(), s.length)).into_owned();
    let (method, target) = if response.is_none() { (span(head.method), span(head.target)) } else { (String::new(), String::new()) };
    let ip = client_ip(server, headers, peer);
    let response = response.unwrap_or_else(|| {
        let length_name = cs("Content-Length");
        let length_value = pk::pk_http_headers_get(headers, length_name.as_ptr());
        let length = if length_value.is_null() { 0 } else { CStr::from_ptr(length_value).to_str().ok().and_then(|s| s.trim().parse().ok()).unwrap_or(usize::MAX) };
        if length > MAX_BODY {
            return error(413, "body too large");
        }
        while data.len() < head_length + length {
            let mut received = 0usize;
            if pk::pk_socket_read(socket, chunk.as_mut_ptr().cast(), chunk.len(), 5000, &mut received) != pk::PK_OK || received == 0 {
                return error(400, "body cut short");
            }
            data.extend_from_slice(&chunk[..received]);
        }
        route(server, &ip, &method, &target, &data[head_length..head_length + length])
    });
    let reason = CStr::from_ptr(pk::pk_http_status_text(response.status)).to_string_lossy();
    let cors = if target.starts_with("/api/") { format!("Access-Control-Allow-Origin: {}\r\nVary: Origin\r\n", server.policy.cors_origin) } else { String::new() };
    let head_text = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{cors}{}\r\n",
        response.status,
        response.content_type,
        response.body.len(),
        response.extra
    );
    let _ = pk::pk_socket_write_all(socket, head_text.as_ptr().cast(), head_text.len(), 5000);
    if method != "HEAD" {
        let _ = pk::pk_socket_write_all(socket, response.body.as_ptr().cast(), response.body.len(), 5000);
    }
    pk::pk_http_headers_free(headers);
    pk::pk_socket_close(socket);
    let micros = dv::dv_timer_elapsed_ns(&mut timer) / 1000;
    if target.starts_with("/api/") || response.status >= 400 {
        server.log(
            hw::HW_LOG_INFO,
            "request",
            &[("method", method), ("path", target), ("status", response.status.to_string()), ("ip", ip), ("us", micros.to_string())],
        );
    }
}

struct Job {
    server: *const Server,
    socket: *mut pk::pk_socket,
    peer: pk::pk_address,
}

unsafe extern "C" fn connection_task(arg: *mut c_void) {
    let job = Box::from_raw(arg as *mut Job);
    handle(&*job.server, job.socket, &job.peer);
}

unsafe extern "C" fn on_score(user_data: *mut c_void, event: *const hw::hw_event) -> hw::hw_event_action {
    let server = &*(user_data as *const Server);
    let text = CStr::from_ptr((*event).payload.cast()).to_string_lossy().into_owned();
    for board in BOARDS {
        // the next GET of each board rebuilds its body
        let key = board.cache_key();
        server.locked(|_| hw::hw_cache_invalidate(server.cache, key.as_ptr().cast(), key.len()));
    }
    server.log(hw::HW_LOG_INFO, "new score", &[("entry", text)]);
    hw::HW_EVENT_CONTINUE
}

unsafe extern "C" fn housekeeping(user_data: *mut c_void, _id: u64, _now: u64) {
    let server = &*(user_data as *const Server);
    let now = now_ms();
    let (removed, active) = server.locked(|state| {
        let before = state.runs.len();
        state.runs.retain(|_, r| now.saturating_sub(r.issued_ms) < TOKEN_LIFETIME_MS);
        // Forget visitors idle for 10 minutes (their buckets are full again by then).
        state.limits.retain(|_, l| (now as i64) - l.api.updated_ms.max(l.submit.updated_ms) < 600_000);
        (before - state.runs.len(), state.runs.len())
    });
    let requests = sq::sq_atomic_i64_load(&*server.requests as *const _ as *mut _);
    server.log(hw::HW_LOG_INFO, "stats", &[("requests", requests.to_string()), ("runs", active.to_string()), ("expired", removed.to_string())]);
}

// --------------------------------------------------------------------------- start-up
struct Options {
    host: String,
    port: i64,
    static_dir: String,
    data_dir: String,
    threads: i64,
    policy: Policy,
}

fn parse_args(config: *mut hw::hw_config) -> Options {
    unsafe {
        let mut cli = ptr::null_mut();
        let (program, about) = (cs("vault-server"), cs("Serves Vault Runner and keeps its top-10 leaderboard."));
        if dv::dv_cli_create(program.as_ptr(), about.as_ptr(), &mut cli) != dv::DV_OK {
            fail("dv_cli_create failed");
        }
        let options = [
            ("host", b'H', dv::DV_CLI_STRING, "Address to listen on (server.host)"),
            ("port", b'p', dv::DV_CLI_INT, "Port to listen on (server.port)"),
            ("static", b's', dv::DV_CLI_STRING, "Folder with index.html and the game files (server.static)"),
            ("data", b'd', dv::DV_CLI_STRING, "Folder for the leaderboard and key (server.data)"),
            ("threads", b't', dv::DV_CLI_INT, "Worker threads (server.threads)"),
            ("mode", b'm', dv::DV_CLI_STRING, "all, static (the page only) or api (/api/* only) (server.mode)"),
            ("cors", b'c', dv::DV_CLI_STRING, "Access-Control-Allow-Origin for the API (server.cors_origin)"),
        ];
        let mut keep = Vec::new();
        for (name, short, kind, help) in options {
            let (name, help) = (cs(name), cs(help));
            let option = dv::dv_cli_option { long_name: name.as_ptr(), short_name: short as c_char, type_: kind, help: help.as_ptr(), ..Default::default() };
            let _ = dv::dv_cli_add_option(cli, &option);
            keep.push((name, help));
        }
        let argv: Vec<CString> = std::env::args().map(|a| cs(&a)).collect();
        let pointers: Vec<*const c_char> = argv.iter().map(|a| a.as_ptr()).collect();
        if dv::dv_cli_parse(cli, pointers.len() as i32, pointers.as_ptr()) != dv::DV_OK {
            fail(&CStr::from_ptr(dv::dv_cli_error(cli)).to_string_lossy());
        }
        if dv::dv_cli_help_requested(cli) {
            let mut text = vec![0 as c_char; 4096];
            let _ = dv::dv_cli_help(dv::dv_cli_active(cli), text.as_mut_ptr(), text.len(), ptr::null_mut());
            println!("{}", CStr::from_ptr(text.as_ptr()).to_string_lossy());
            std::process::exit(0);
        }
        // The command line wins over VAULT_SERVER_* variables, which win over server.ini.
        let text = |name: &str, key: &str| -> String {
            let n = cs(name);
            let mut value: *const c_char = ptr::null();
            if dv::dv_cli_is_set(cli, n.as_ptr()) && dv::dv_cli_get_string(cli, n.as_ptr(), &mut value) == dv::DV_OK && !value.is_null() {
                return CStr::from_ptr(value).to_string_lossy().into_owned();
            }
            let k = cs(key);
            let found = hw::hw_config_get_string(config, k.as_ptr(), ptr::null());
            if found.is_null() { String::new() } else { CStr::from_ptr(found).to_string_lossy().into_owned() }
        };
        let int = |name: &str, key: &str| -> i64 {
            let n = cs(name);
            let mut value = 0i64;
            if dv::dv_cli_is_set(cli, n.as_ptr()) && dv::dv_cli_get_int(cli, n.as_ptr(), &mut value) == dv::DV_OK {
                return value;
            }
            let k = cs(key);
            if hw::hw_config_get_int(config, k.as_ptr(), &mut value) != hw::HW_OK {
                fail(&format!("{key} must be a number"));
            }
            value
        };
        let options = Options {
            host: text("host", "server.host"),
            port: int("port", "server.port"),
            static_dir: text("static", "server.static"),
            data_dir: text("data", "server.data"),
            threads: int("threads", "server.threads"),
            policy: Policy {
                mode: match text("mode", "server.mode").as_str() {
                    "all" => Mode::All,
                    "static" => Mode::Static,
                    "api" => Mode::Api,
                    other => fail(&format!("--mode must be all, static or api, not '{other}'")),
                },
                cors_origin: text("cors", "server.cors_origin"),
                ip_header: text("", "server.client_ip_header"),
                submit_every_s: int("", "server.submit_every_s").max(1) as f64,
                api_per_minute: int("", "server.api_per_minute").max(1) as f64,
            },
        };
        dv::dv_cli_free(cli);
        drop(keep);
        options
    }
}

fn options_mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::All => "all",
        Mode::Static => "static",
        Mode::Api => "api",
    }
}

fn main() {
    unsafe {
        let mut config = ptr::null_mut();
        if hw::hw_config_create(&mut config) != hw::HW_OK {
            fail("hw_config_create failed");
        }
        for (key, value) in [
            ("server.host", "127.0.0.1"),
            ("server.port", "8080"),
            ("server.static", "static"),
            ("server.data", "data"),
            ("server.threads", "4"),
            ("server.mode", "all"),
            ("server.cors_origin", "*"),
            ("server.client_ip_header", "CF-Connecting-IP"),
            ("server.submit_every_s", "30"),
            ("server.api_per_minute", "60"),
        ] {
            let (k, v) = (cs(key), cs(value));
            let _ = hw::hw_config_set_default(config, k.as_ptr(), v.as_ptr());
        }
        let prefix = cs("VAULT_"); // VAULT_SERVER_PORT=9000
        let _ = hw::hw_config_set_env_prefix(config, prefix.as_ptr());
        if Path::new("server.ini").exists() {
            let file = cs("server.ini");
            if hw::hw_config_load_file(config, file.as_ptr()) != hw::HW_OK {
                fail(&CStr::from_ptr(hw::hw_config_error(config)).to_string_lossy());
            }
        }
        let options = parse_args(config);
        hw::hw_config_free(config);

        let data_dir = PathBuf::from(&options.data_dir);
        if std::fs::create_dir_all(&data_dir).is_err() {
            fail(&format!("cannot create {}", data_dir.display()));
        }
        let mut log = ptr::null_mut();
        let _ = hw::hw_logger_create(&mut log);
        let _ = hw::hw_logger_add_console_sink(log, hw::HW_LOG_INFO, hw::HW_LOG_FORMAT_TEXT, ptr::null_mut());
        let log_file = cs(&data_dir.join("server.log").display().to_string());
        let _ = hw::hw_logger_add_file_sink(log, log_file.as_ptr(), hw::HW_LOG_INFO, hw::HW_LOG_FORMAT_JSON, 5_000_000, 3, ptr::null_mut());

        let mut lock = ptr::null_mut();
        let mut cache = ptr::null_mut();
        let mut bus = ptr::null_mut();
        if sq::sq_mutex_create(&mut lock) != sq::SQ_OK || hw::hw_cache_create(16, 64 * 1024, &mut cache) != hw::HW_OK || hw::hw_event_bus_create(&mut bus) != hw::HW_OK {
            fail("out of memory");
        }
        let mut rng = pg::pg_rng::default();
        pg::pg_rng_seed(&mut rng, now_ms());
        let mut server = Box::new(Server {
            lock,
            state: UnsafeCell::new(State { scores: [Vec::new(), Vec::new(), Vec::new()], runs: HashMap::new(), limits: HashMap::new(), rng }),
            requests: Box::default(),
            log,
            cache,
            bus,
            score_event: 0,
            key: load_key(&data_dir),
            static_dir: PathBuf::from(&options.static_dir),
            data_dir,
            policy: options.policy,
        });
        let score_name = cs("score");
        let _ = hw::hw_event_bus_register_type(bus, score_name.as_ptr(), &mut server.score_event);
        for board in BOARDS {
            let scores = load_scores(&server, board);
            server.locked(|state| state.scores[board.index()] = scores);
        }
        let server: &'static Server = Box::leak(server);
        let me = (server as *const Server).cast_mut().cast();
        let _ = hw::hw_event_bus_subscribe(bus, server.score_event, 0, Some(on_score), me, ptr::null_mut());

        let mut scheduler = ptr::null_mut();
        let _ = hw::hw_scheduler_create(&mut scheduler);
        let _ = hw::hw_scheduler_set_time(scheduler, hw::hw_clock_monotonic_ms());
        let _ = hw::hw_scheduler_every(scheduler, 60_000, Some(housekeeping), me, ptr::null_mut());

        let mut pool = ptr::null_mut();
        if sq::sq_pool_create(options.threads.clamp(1, 64) as usize, &mut pool) != sq::SQ_OK {
            fail("cannot start worker threads");
        }
        let mut address = pk::pk_address::default();
        let host = cs(&options.host);
        if pk::pk_address_parse(host.as_ptr(), options.port as u16, &mut address) != pk::PK_OK {
            fail(&format!("bad host address {}", options.host));
        }
        let mut listener = ptr::null_mut();
        if pk::pk_tcp_listen(ptr::null(), &address, 128, &mut listener) != pk::PK_OK {
            fail(&format!("cannot listen on {}:{} (in use?)", options.host, options.port));
        }
        let static_ok = server.policy.mode == Mode::Api || (server.static_dir.join("index.html").exists() && server.static_dir.join("vault-client.js").exists());
        server.log(
            hw::HW_LOG_INFO,
            "listening",
            &[
                ("url", format!("http://{}:{}/", options.host, options.port)),
                ("mode", options_mode_name(server.policy.mode).into()),
                ("scores", server.locked(|s| s.scores.iter().map(Vec::len).sum::<usize>()).to_string()),
            ],
        );
        if !static_ok {
            server.log(hw::HW_LOG_WARN, "game files missing: run ./build.sh first", &[("static", server.static_dir.display().to_string())]);
        }
        loop {
            let mut socket = ptr::null_mut();
            let mut peer = pk::pk_address::default();
            let status = pk::pk_tcp_accept(listener, 500, &mut socket, &mut peer);
            if status == pk::PK_OK {
                let job = Box::into_raw(Box::new(Job { server, socket, peer }));
                if sq::sq_pool_submit(pool, Some(connection_task), job.cast()) != sq::SQ_OK {
                    let job = Box::from_raw(job);
                    pk::pk_socket_close(job.socket);
                }
            }
            let _ = hw::hw_scheduler_tick(scheduler, hw::hw_clock_monotonic_ms(), ptr::null_mut());
        }
    }
}
