// Link settings for the Emscripten build (ignored for other targets).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("emscripten") {
        return;
    }
    let exported = [
        "_main", "_malloc", "_free", "_vr_start", "_vr_input", "_vr_tick", "_vr_state", "_vr_tiles",
        "_vr_events", "_vr_submit_json", "_vr_seed_from_url", "_vr_freeze", "_vr_freeze_left", "_vr_guard_paths", "_vr_shoot", "_vr3_build", "_vr3_tiles", "_vr3_path",
    ];
    for arg in [
        format!("-sEXPORTED_FUNCTIONS={}", exported.join(",")),
        "-sEXPORTED_RUNTIME_METHODS=UTF8ToString,stringToUTF8,lengthBytesUTF8,HEAP32,HEAPU8".to_string(),
        "-sALLOW_MEMORY_GROWTH=1".to_string(),
        "-sENVIRONMENT=web,node".to_string(),
    ] {
        println!("cargo:rustc-link-arg={arg}");
    }
}
