//! Starling: the launcher statics the iOS game reads (`HAND_MOTION`, `SHOW_AI`), kept in
//! the client lib so client gameplay can read them on iOS. The launcher itself lives in
//! `sunrise-client`'s `ha_launcher`; ported from pocket's `ha_launcher/mod.rs`.

/// Whether the held item swings with the authored hand motion (settings).
pub static HAND_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the AI control panel entry shows on the HUD.
pub static SHOW_AI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
