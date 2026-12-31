//! iOS: the load checkpoints of the client's pack-reload trace, from this side of the
//! crate split.
//!
//! Pocket kept one trace (`patrix.log`, armed while a selected pack is named patrix) for
//! the whole client; after the split the trace itself lives in `sunrise-client-gameplay`'s
//! `world::packs`, where the render and GameController probes are reachable, and its
//! `mark_loading`/`finish_trace` arm and disarm this side too. What stays here is the
//! checkpoint at the stages `resource_load` reaches: the heap, headroom and Metal numbers
//! have no probe this crate may call (render sits above it), so they stay `?` and the
//! stage order and timings are the trace.

static PATRIX: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Arms the checkpoints while a selected pack is the patrix one (the client's
/// `mark_loading` calls this beside its own bookkeeping).
pub fn mark_loading(selected: &[String]) {
    if !selected.is_empty() {
        let active = selected
            .iter()
            .any(|id| id.to_ascii_lowercase().contains("patrix"));
        *PATRIX.lock().unwrap_or_else(|e| e.into_inner()) = active.then(std::time::Instant::now);
    }
}

/// One checkpoint, then disarm (the client's `finish_trace` calls this beside its own).
pub fn finish_trace(stage: &str) {
    patrix_stage(stage);
    *PATRIX.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Appends one sparse checkpoint to `patrix.log` while armed; silent otherwise, so a
/// jetsam kill or a force quit mid-load leaves the last stage reached behind.
pub fn patrix_stage(stage: &str) {
    use std::io::Write;
    let state = PATRIX.lock().unwrap_or_else(|e| e.into_inner());
    let Some(start) = *state else { return };
    let dir = crate::game::game_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("patrix.log");
    if path.metadata().is_ok_and(|m| m.len() >= 512 * 1024) {
        let _ = std::fs::rename(&path, dir.join("patrix-previous.log"));
    }
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            out,
            "+{}ms {stage} heapMiB=? headroomMiB=? footprintMiB=? metalMiB=? thermal=? lowPower=?",
            start.elapsed().as_millis()
        );
    }
}
