//! iOS AI control hook, installed by the app (`horizon-ios-game`); the game's AI panel
//! calls through this. Kept in the client lib so client gameplay can read it without
//! depending on the app crate; `sunrise-client`'s `ios` module re-exports it.

/// The hook the app installs: settings JSON, the masked API key, and goal control.
#[derive(Clone, Copy)]
pub struct AiControlHook {
    pub settings_json: fn() -> String,
    pub save_settings_json: fn(String) -> Result<(), String>,
    pub has_api_key: fn() -> bool,
    pub api_key_masked: fn() -> String,
    pub set_api_key: fn(String) -> Result<(), String>,
    pub reveal_api_key: fn() -> Result<String, String>,
    pub clear_api_key: fn() -> Result<(), String>,
    pub test_connection: fn() -> String,
    pub start_goal: fn(String) -> Result<(), String>,
    pub start_json: fn(String) -> Result<(), String>,
    pub stop: fn(),
    pub status_json: fn() -> String,
    pub log_text: fn() -> String,
}

static AI_CONTROL: std::sync::OnceLock<AiControlHook> = std::sync::OnceLock::new();

pub fn install_ai_control(hook: AiControlHook) {
    let _ = AI_CONTROL.set(hook);
}

pub fn ai_control() -> Option<&'static AiControlHook> {
    AI_CONTROL.get()
}
