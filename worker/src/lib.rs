//! Vault Runner on Cloudflare Workers.
//!
//! The game page is served from static assets (../static). Requests to /api/* come here and go to
//! one Durable Object, `Leaderboard`, which keeps the top 10 and checks every score:
//!   POST /api/start     {"token": "...", "seed": N}   (optional ?seed=N to replay a map)
//!   GET  /api/scores    [{"name", "score", "level", "when"}, ...]   (top 10)
//!   POST /api/scores    {"token", "name", "score", "level"} -> {"rank": R, "scores": [...]}
//!
//! Rules are the same as the self-hosted server (../server): signed run tokens that expire after
//! 3 hours and work once, a score cap per level, at least 5 s per level, names of 1 to 16
//! characters, and per-visitor limits (one score per 30 s, 60 API requests a minute).
//!
//! Libraries used (C, built for wasm32 together with this crate):
//!   Lockspan    HMAC-SHA256 run tokens, constant-time compare
//!   Dataforge   JSON requests, responses and the stored leaderboard
//!   Metrikly    run ids (UUID text), RFC 3339 timestamps, UTF-8 name checks
//!   Packetra    per-visitor rate limits (token buckets), query strings

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;

use dataforge as df;
use lockspan as ls;
use metrikly as mk;
use packetra as pk;
use worker::*;

mod libc;

const TOKEN_LIFETIME_MS: u64 = 3 * 60 * 60 * 1000;
const MAX_BODY: usize = 8 * 1024;
const MAX_NAME_CHARS: usize = 16;
const SCORES: &str = "scores";
const USED_RUNS: &str = "used-runs";

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    // Assets answer every other path first; anything else that reaches the Worker is unknown.
    if !req.path().starts_with("/api/") {
        return json_response(404, error_body("not found"), &env);
    }
    let board = env.durable_object("LEADERBOARD")?.id_from_name("global")?.get_stub()?;
    board.fetch_with_request(req).await
}

// --------------------------------------------------------------------------- the leaderboard

#[derive(Clone)]
struct Entry {
    name: String,
    score: i64,
    level: i64,
    seed: i64,
    when: String,
}

/// Per-visitor token buckets (Packetra). Kept in memory: they reset if the object is unloaded.
struct Limits {
    submit: pk::pk_rate_limiter,
    api: pk::pk_rate_limiter,
}

struct Board {
    scores: Option<Vec<Entry>>,
    limits: HashMap<String, Limits>,
}

#[durable_object]
pub struct Leaderboard {
    state: State,
    env: Env,
    board: RefCell<Board>,
}

impl DurableObject for Leaderboard {
    fn new(state: State, env: Env) -> Self {
        Self { state, env, board: RefCell::new(Board { scores: None, limits: HashMap::new() }) }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let method = req.method();
        let url = req.url()?;
        let path = url.path().to_string();
        let query = url.query().unwrap_or("").to_string();

        if method == Method::Options {
            // CORS preflight: the page may live on another host (vault-api.parshwa.blog).
            let headers = cors_headers(&self.env)?;
            headers.set("Access-Control-Allow-Methods", "GET, POST, OPTIONS")?;
            headers.set("Access-Control-Allow-Headers", "Content-Type")?;
            headers.set("Access-Control-Max-Age", "86400")?;
            return Ok(Response::empty()?.with_status(204).with_headers(headers));
        }

        let ip = req.headers().get("CF-Connecting-IP")?.unwrap_or_else(|| "unknown".into());
        let submit = method == Method::Post && path == "/api/scores";
        let limited = self.rate_limit(&ip, false).and_then(|()| if submit { self.rate_limit(&ip, true) } else { Ok(()) });
        if let Err(wait) = limited {
            let what = if submit { "one score per 30 seconds" } else { "too many requests" };
            let response = json_response(429, error_body(&format!("{what}: try again in {wait} s")), &self.env)?;
            response.headers().set("Retry-After", &wait.to_string())?;
            return Ok(response);
        }

        let (status, body) = match (method, path.as_str()) {
            (Method::Get, "/api/scores") => (200, scores_json(&self.scores().await?)),
            (Method::Post, "/api/start") => self.start_run(&query)?,
            (Method::Post, "/api/scores") => {
                let body = req.bytes().await?;
                if body.len() > MAX_BODY {
                    (413, error_body("body too large"))
                } else {
                    self.submit_score(&body).await?
                }
            }
            (_, "/api/scores" | "/api/start") => (405, error_body("method not allowed")),
            _ => (404, error_body("not found")),
        };
        json_response(status, body, &self.env)
    }
}

impl Leaderboard {
    fn var_f64(&self, name: &str, fallback: f64) -> f64 {
        self.env.var(name).ok().and_then(|v| v.to_string().parse().ok()).filter(|v: &f64| *v > 0.0).unwrap_or(fallback)
    }

    /// Takes a token for `ip`; Err(seconds to wait) when the visitor is over the limit.
    fn rate_limit(&self, ip: &str, submit: bool) -> std::result::Result<(), u32> {
        let now = now_ms() as i64;
        let every = self.var_f64("SUBMIT_EVERY_S", 30.0);
        let per_minute = self.var_f64("API_PER_MINUTE", 60.0);
        let mut board = self.board.borrow_mut();
        if board.limits.len() > 10_000 {
            board.limits.clear(); // a crude cap on memory
        }
        let limits = board.limits.entry(ip.to_string()).or_insert_with(|| unsafe {
            let mut l = Limits { submit: pk::pk_rate_limiter::default(), api: pk::pk_rate_limiter::default() };
            let _ = pk::pk_rate_limiter_init(&mut l.submit, 1.0 / every, 1.0, now);
            let _ = pk::pk_rate_limiter_init(&mut l.api, per_minute / 60.0, per_minute, now);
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
    }

    fn key(&self) -> Result<[u8; 32]> {
        let text = self.env.secret("VAULT_KEY").map(|s| s.to_string()).unwrap_or_default();
        unhex(text.trim()).ok_or_else(|| Error::RustError("VAULT_KEY must be 64 hex characters (wrangler secret put VAULT_KEY)".into()))
    }

    fn token_tag(&self, run: &str, seed: u32, issued_ms: u64) -> Result<String> {
        let key = self.key()?;
        let data = format!("{run}|{seed}|{issued_ms}");
        let mut tag = [0u8; 32];
        unsafe {
            let _ = ls::ls_hmac_sha256_compute(key.as_ptr().cast(), key.len(), data.as_ptr().cast(), data.len(), tag.as_mut_ptr());
        }
        Ok(hex(&tag))
    }

    async fn scores(&self) -> Result<Vec<Entry>> {
        if let Some(scores) = self.board.borrow().scores.clone() {
            return Ok(scores);
        }
        let stored: Option<String> = self.state.storage().get(SCORES).await?;
        let scores = stored.map(|text| parse_scores(text.as_bytes())).unwrap_or_default();
        self.board.borrow_mut().scores = Some(scores.clone());
        Ok(scores)
    }

    /// A new run: token = "<run id>.<seed>.<issued ms>.<HMAC of the three>". Nothing is stored
    /// until the run's score comes back.
    fn start_run(&self, query: &str) -> Result<(u16, Vec<u8>)> {
        let wanted = query_value(query, "seed").and_then(|s| s.parse::<u32>().ok()).filter(|s| (1..=999_999).contains(s));
        let mut random = [0u8; 20];
        getrandom::getrandom(&mut random).map_err(|e| Error::RustError(e.to_string()))?;
        let seed = wanted.unwrap_or(1 + u32::from_le_bytes([random[16], random[17], random[18], random[19]]) % 999_999);
        let run = run_id(&random[..16]);
        let issued_ms = now_ms();
        let token = format!("{run}.{seed}.{issued_ms}.{}", self.token_tag(&run, seed, issued_ms)?);
        Ok((200, write_json(|w| unsafe { write_object(w, &[("token", Json::Str(&token)), ("seed", Json::Int(seed.into()))]) })))
    }

    async fn submit_score(&self, body: &[u8]) -> Result<(u16, Vec<u8>)> {
        let fields = Doc::parse(body).map(|doc| {
            let root = doc.root();
            (field_text(root, "token"), field_text(root, "name"), field_int(root, "score"), field_int(root, "level"))
        });
        let Some(fields) = fields else { return Ok((400, error_body("body is not JSON"))) };
        let (Some(token), Some(raw_name), Some(score), Some(level)) = fields else {
            return Ok((400, error_body("need token, name, score and level")));
        };
        let Some(name) = clean_name(&raw_name) else { return Ok((400, error_body("name must be 1 to 16 characters"))) };
        if !(1..=99).contains(&level) || score < 0 || score > max_score(level) {
            return Ok((400, error_body("score is not possible")));
        }

        // Check the token's signature, age and that it was not used before.
        let parts: Vec<&str> = token.split('.').collect();
        let [run, seed, issued, tag] = parts[..] else { return Ok((400, error_body("bad token"))) };
        let (Ok(seed), Ok(issued_ms)) = (seed.parse::<u32>(), issued.parse::<u64>()) else {
            return Ok((400, error_body("bad token")));
        };
        let expected = self.token_tag(run, seed, issued_ms)?;
        let same = expected.len() == tag.len() && unsafe { ls::ls_ct_equal(expected.as_ptr().cast(), tag.as_ptr().cast(), tag.len()) };
        if !same {
            return Ok((400, error_body("bad token")));
        }
        let now = now_ms();
        if now.saturating_sub(issued_ms) > TOKEN_LIFETIME_MS {
            return Ok((400, error_body("unknown or expired token")));
        }
        if now.saturating_sub(issued_ms) < (level as u64) * 5_000 {
            return Ok((400, error_body("that was too fast")));
        }
        let storage = self.state.storage();
        let used: Option<String> = storage.get(USED_RUNS).await?;
        let mut used = parse_used(used.as_deref().unwrap_or(""), now);
        if used.contains_key(run) {
            return Ok((400, error_body("this run was already submitted")));
        }
        used.insert(run.to_string(), issued_ms);

        let mut scores = self.scores().await?;
        scores.push(Entry { name: name.clone(), score, level, seed: seed.into(), when: now_rfc3339(now) });
        scores.sort_by_key(|e| -e.score); // stable: earlier scores win ties
        scores.truncate(10);
        let rank = scores.iter().position(|e| e.name == name && e.score == score && e.level == level).map_or(0, |i| i + 1);

        let stored = String::from_utf8(write_json(|w| unsafe { write_scores(w, &scores, true) })).unwrap_or_default();
        storage.put(SCORES, stored).await?;
        storage.put(USED_RUNS, format_used(&used)).await?;
        self.board.borrow_mut().scores = Some(scores.clone());

        Ok((
            200,
            write_json(|w| unsafe {
                let _ = df::df_json_writer_begin_object(w);
                let _ = df::df_json_writer_key(w, "rank".as_ptr().cast(), 4);
                let _ = df::df_json_writer_int64(w, rank as i64);
                let _ = df::df_json_writer_key(w, "scores".as_ptr().cast(), 6);
                write_scores(w, &scores, false);
                let _ = df::df_json_writer_end_object(w);
            }),
        ))
    }
}

/// Most points a run could score by `level` (gems, exit bonus and speed bonus per level).
fn max_score(level: i64) -> i64 {
    (1..=level).map(|l| (5 + l) * 10 + 100 * l + 180).sum()
}

/// Run ids of submitted scores, "id issued_ms" per line; tokens older than the lifetime are dropped.
fn parse_used(text: &str, now: u64) -> HashMap<String, u64> {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(run, issued)| Some((run.to_string(), issued.parse::<u64>().ok()?)))
        .filter(|(_, issued)| now.saturating_sub(*issued) <= TOKEN_LIFETIME_MS)
        .collect()
}

fn format_used(used: &HashMap<String, u64>) -> String {
    used.iter().map(|(run, issued)| format!("{run} {issued}\n")).collect()
}

// --------------------------------------------------------------------------- responses

fn cors_headers(env: &Env) -> Result<Headers> {
    let headers = Headers::new();
    let origin = env.var("CORS_ORIGIN").map(|v| v.to_string()).unwrap_or_else(|_| "*".into());
    headers.set("Access-Control-Allow-Origin", &origin)?;
    Ok(headers)
}

fn json_response(status: u16, body: Vec<u8>, env: &Env) -> Result<Response> {
    let headers = cors_headers(env)?;
    headers.set("Content-Type", "application/json")?;
    headers.set("Cache-Control", "no-store")?;
    Ok(Response::from_bytes(body)?.with_status(status).with_headers(headers))
}

fn error_body(message: &str) -> Vec<u8> {
    write_json(|w| unsafe { write_object(w, &[("error", Json::Str(message))]) })
}

fn scores_json(scores: &[Entry]) -> Vec<u8> {
    write_json(|w| unsafe { write_scores(w, scores, false) })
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

fn write_json(build: impl FnOnce(*mut df::df_json_writer)) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    unsafe {
        let options = df::df_json_write_options::default();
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
    let key = CString::new(key).ok()?;
    let (mut out, mut length): (*const c_char, usize) = (ptr::null(), 0);
    unsafe {
        if df::df_json_get_string(df::df_json_object_get(object, key.as_ptr()), &mut out, &mut length) != df::DF_OK {
            return None;
        }
        Some(String::from_utf8_lossy(std::slice::from_raw_parts(out.cast::<u8>(), length)).into_owned())
    }
}

fn field_int(object: *const df::df_json, key: &str) -> Option<i64> {
    let key = CString::new(key).ok()?;
    let mut value = 0i64;
    unsafe { (df::df_json_get_int64(df::df_json_object_get(object, key.as_ptr()), &mut value) == df::DF_OK).then_some(value) }
}

fn parse_scores(data: &[u8]) -> Vec<Entry> {
    let Some(doc) = Doc::parse(data) else { return Vec::new() };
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

// --------------------------------------------------------------------------- small helpers

fn now_ms() -> u64 {
    Date::now().as_millis()
}

/// A UUID v4 from 16 random bytes, as text (Metrikly).
fn run_id(random: &[u8]) -> String {
    let mut uuid = mk::mk_uuid { bytes: [0; 16] };
    uuid.bytes.copy_from_slice(random);
    uuid.bytes[6] = (uuid.bytes[6] & 0x0f) | 0x40;
    uuid.bytes[8] = (uuid.bytes[8] & 0x3f) | 0x80;
    let mut text = [0 as c_char; 37];
    unsafe {
        let _ = mk::mk_uuid_format(&uuid, text.as_mut_ptr());
        CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
    }
}

/// "2026-12-16T17:30:00Z" for `ms` since the epoch (Metrikly).
fn now_rfc3339(ms: u64) -> String {
    unsafe {
        let stamp = mk::mk_timestamp { seconds: (ms / 1000) as i64, nanoseconds: 0 };
        let mut when: mk::mk_datetime = std::mem::zeroed();
        let mut text = [0 as c_char; 64];
        if mk::mk_datetime_from_timestamp(stamp, 0, &mut when) != mk::MK_OK
            || mk::mk_datetime_format_rfc3339(&when, text.as_mut_ptr(), text.len(), ptr::null_mut()) != mk::MK_OK
        {
            return String::new();
        }
        CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
    }
}

/// 1 to 16 characters of valid UTF-8 with no control characters, spaces trimmed (Metrikly).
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

/// One value from a query string (Packetra).
fn query_value(query: &str, key: &str) -> Option<String> {
    let key = CString::new(key).ok()?;
    let mut out = [0 as c_char; 64];
    let mut written = 0usize;
    unsafe {
        if pk::pk_query_get(query.as_ptr().cast(), query.len(), key.as_ptr(), out.as_mut_ptr(), out.len(), &mut written) != pk::PK_OK {
            return None;
        }
        Some(String::from_utf8_lossy(std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), written)).into_owned())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}
