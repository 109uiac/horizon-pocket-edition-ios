// game-module-cfg: any(target_os = "android", target_os = "ios")
// Adapted from Sunrise Android at fa548eb7abe91c194d3780e4580b9746323cd606 (MIT).
// Copyright (c) 2026 Ludovic Marie and the Sunrise contributors.
// See THIRD_PARTY_NOTICES.md and LICENSE.
//! Extra desktop keys, a touch keyboard and menu scrolling on Android.
use super::input_trace::InputOrigin;
use super::*;
use sunrise_client::extras::local as ios_tools;
use sunrise_client::{
    android_control_keyboard::Output,
    android_control_ui::{Action, Gesture},
    debug_keys::KeyAction,
};
use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
use winit::event::{Touch, TouchPhase};
#[cfg(target_os = "android")]
mod mobile_platform;
// iOS: the window's keyboard and UIKit's haptics in place of Android's (IOS-SYNC.md).
#[cfg(target_os = "ios")]
#[path = "mobile_platform_ios.rs"]
mod mobile_platform;

#[derive(Default)]
pub(super) struct MobileControls {
    pub controls: sunrise_client::android_controls::TouchControls,
    pub keypad: sunrise_client::keypad::Keypad,
    pub ui: sunrise_client::android_control_ui::TouchUi,
    custom_keys: std::collections::HashSet<KeyCode>,
    custom_pressed_at: std::collections::HashMap<String, u64>,
    late_custom_releases: Vec<String>,
    hardware_keys: std::collections::HashSet<KeyCode>,
    pub touch_shield: bool,
    pub touch_aim: Option<[f32; 2]>,
    pub loaded: bool,
    #[cfg(target_os = "ios")]
    hid_sample: Option<(Instant, bool, bool)>,
    #[cfg(target_os = "ios")]
    hub_refresh: Option<Instant>,
    frame_at: Option<Instant>,
    was_in_menu: Option<bool>,
    /// The options changed the touch settings since they were last written (`mobile_options_apply`).
    touch_unsaved: bool,
    /// Starling: the press of the Attack button being held (`attack_hold_step`).
    attack_hold: sunrise_client::android_controls::pocket::AttackHold,
    /// Starling: the finger that landed on the hotbar and slides along it.
    pub hotbar: sunrise_client::android_controls::pocket::HotbarSlide,
    /// Starling: the hold of the Use button that is placing blocks (`place_hold_step`).
    place_hold: sunrise_client::android_controls::pocket::PlaceHold,
    /// Starling: the Bridge button's hold on the view, while it is on (`bridge_step`).
    bridge: Option<Bridging>,
    /// Starling: "Sound on silent" as the audio session has it (None: as the app started).
    #[cfg(target_os = "ios")]
    silent_applied: Option<bool>,
}

/// Starling: the Bridge button on (`pocket::BridgeView`).
#[derive(Clone, Copy, Debug)]
struct Bridging {
    /// The side of the block stood on that blocks go on.
    face: [i32; 3],
    /// The eighths of a turn the view is to the right of straight back along the bridge: the
    /// movement keys turn as many to the left (`bridge_turn`).
    turn: i32,
    /// The view it turned the player to: another turn (a swipe, the server) ends it.
    yaw: f32,
    pitch: f32,
    /// The dimension it began in: another one ends it.
    dim: Dim,
}

/// How much of a turn is kept while a held Attack button steers over a creature.
const ON_TARGET_TURN: f32 = 0.6;

/// Whether the touch controls draw: their menu state `drawn` is this frame's `now` (not one
/// from before the screen changed), and they are either the menu's or a world's (`in_world`).
fn controls_drawn(now: bool, drawn: bool, in_world: bool) -> bool {
    now == drawn && (now || in_world)
}

/// The wheel a Scroll Wheel button turns, as `ScrollWheelHandler::next_selection` reads it: up
/// is a step back to the slot before, down a step on to the next.
fn scroll_button_wheel(token: &str) -> Option<f64> {
    match token {
        "mouse.scroll.up" => Some(1.0),
        "mouse.scroll.down" => Some(-1.0),
        _ => None,
    }
}

/// Whether a hold on the view uses a stack of the hand (`has_use`: it acts on a right click and
/// is not one a tap uses) and not mines: not when it is a shield (`blocks`), which has its own
/// button, unless it is also something to eat or drink (`consumable`).
fn hold_uses_stack(has_use: bool, blocks: bool, consumable: bool) -> bool {
    has_use && (!blocks || consumable)
}

/// Whether a hold on the view uses an item instead of mining: a rocket boosting a glide, the main
/// hand's item, or the off hand's when no block is aimed at (aimed at one, the hold mines it,
/// whatever the off hand holds).
fn hold_uses_item(rocket: bool, main: bool, off: bool, block_aimed: bool) -> bool {
    rocket || main || (off && !block_aimed)
}

impl ClientGame<'_> {
    pub(in crate::game) fn mobile_keypad_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &dyn super::event_loop::EventLoopCtl,
        event: &winit::event::KeyEvent,
    ) -> bool {
        if !self.client.settings.keypad.enabled {
            return false;
        }
        let Some(key) = sunrise_client::keypad::resolve_key(event.physical_key, &event.logical_key)
        else {
            return false;
        };
        if self.options_waiting_for_key()
            || mobile_platform::active()
            || self.text_field_focused(lp)
        {
            return false;
        }
        if self.pad_in_menu() {
            if let Some(button) = self.client.settings.keypad.menu_button(key) {
                if !event.repeat {
                    self.client.pad.in_use = true;
                    self.pad_menu_button(lp, events, button, event.state == ElementState::Pressed)
                        .unwrap_or_else(|e| log::warn!("Keypad menu: {e}"));
                }
                return true;
            }
            if event.state != ElementState::Released {
                return false;
            }
        }
        self.client
            .mobile
            .keypad
            .configure(&self.client.settings.keypad);
        self.client
            .mobile
            .keypad
            .key(key, event.state == ElementState::Pressed)
    }

    fn mobile_rocket_boost(&self, lp: &crate::game::ClientTurn) -> bool {
        lp.common.pl.player.as_ref().is_some_and(|p| p.fall_flying)
            && self
                .held(&lp.common)
                .into_iter()
                .chain(lp.common.pl.offhand.as_ref())
                .any(|s| s.item.as_ref() == "minecraft:firework_rocket")
    }
    /// Whether a hold on the view uses this stack (eats it, draws it, throws it) in place of
    /// mining. A shield never does, in either hand: it goes up with its own button, or by
    /// crouching where there is none.
    fn mobile_stack_hold_use(&self, stack: &sunrise_client::items::ItemStack) -> bool {
        let has_use = !sunrise_client::android_controls::item_uses_on_tap(&stack.item)
            && self
                .items()
                .get(&stack.item)
                .is_some_and(super::remote::item_has_use);
        let blocks = has_use && self.blocks_attacks(stack).is_some();
        let eats = blocks && self.consumable(stack).is_some();
        hold_uses_stack(has_use, blocks, eats)
    }
    fn mobile_hold_uses_item(&self, lp: &mut crate::game::ClientTurn) -> bool {
        hold_uses_item(
            self.mobile_rocket_boost(lp),
            self.held(&lp.common).is_some_and(|s| {
                self.client.native_input.claimant(&s.item).is_some() || self.mobile_stack_hold_use(s)
            }),
            lp.common.pl.offhand.as_ref().is_some_and(|s| {
                self.client.native_input.claimant(&s.item).is_some() || self.mobile_stack_hold_use(s)
            }),
            self.pick(lp).is_some(),
        )
    }
    /// iOS: a key from the window's keyboard for a field that has no key path of its own, which
    /// Android's text editor types into: the control system's fields (`mobile_platform`), and the
    /// catalog's search box. True when the key was the field's.
    #[cfg(target_os = "ios")]
    pub(in crate::game) fn mobile_ios_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        use winit::keyboard::{Key, NamedKey};
        if mobile_platform::key(event) {
            return true;
        }
        if !self.catalog_typing() {
            return false;
        }
        if event.state == ElementState::Pressed {
            match &event.logical_key {
                Key::Named(NamedKey::Backspace) => self.catalog_backspace(),
                Key::Named(NamedKey::Enter) => self.catalog_submit(),
                // The keyboard away; Back closes the catalog, not this.
                Key::Named(NamedKey::Escape) => self.client.touch.wanted = false,
                _ => {
                    if let Some(text) = event.text.as_ref() {
                        self.catalog_type(text);
                    }
                }
            }
        }
        true
    }
    pub(in crate::game) fn mobile_controls_enabled(&self) -> bool {
        sunrise_client::PHONE
    }
    pub(in crate::game) fn mobile_pad_end(&mut self, released: bool) {
        if released {
            self.client.mobile.touch_aim = None;
        }
    }
    pub(in crate::game) fn mobile_back_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event: &winit::event::KeyEvent,
    ) -> bool {
        use winit::keyboard::{KeyCode, PhysicalKey};
        if event.state != ElementState::Pressed {
            return false;
        }
        if event.physical_key == PhysicalKey::Code(KeyCode::Escape)
            || event.logical_key
                == winit::keyboard::Key::Named(winit::keyboard::NamedKey::BrowserBack)
        {
            if mobile_platform::active() {
                mobile_platform::hide();
                return true;
            }
            if self.dialog_open() {
                if let Err(e) = self.dialog_key(lp, KeyCode::Escape, None) {
                    log::warn!("Dialog Back: {e}");
                }
                return true;
            }
            if self.client.mobile.controls.editor.is_some() {
                self.client.mobile.controls.request_editor_back();
                return true;
            }
            if self.client.mobile.ui.floating_menu {
                self.client.mobile.ui.floating_menu = false;
                return true;
            }
        }
        if let PhysicalKey::Code(key) = event.physical_key {
            if self.client.mobile.controls.editor.is_some()
                && self.client.mobile.controls.capture_custom_key_code(key)
            {
                return true;
            }
            if let Some(token) = self.client.mobile.ui.capture_custom_input_key(key) {
                self.android_custom_token_tap(lp, &token);
                return true;
            }
        }
        false
    }
    /// GoY's virtual Shift is independent of Android's physical modifier reports.
    pub(in crate::game) fn mobile_sneak_held(&self) -> bool {
        self.client.screen == Screen::Playing
            && self.client.title.0.is_none()
            && (self.client.mobile.custom_keys.contains(&KeyCode::ShiftLeft)
                || self
                    .client
                    .mobile
                    .custom_keys
                    .contains(&KeyCode::ShiftRight))
    }
    pub(in crate::game) fn mobile_shift_down(&self) -> bool {
        (matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && self.client.mobile.controls.inventory_shift)
            || self.client.mobile.ui.modifier_latched(KeyCode::ShiftLeft)
            || self.client.mobile.custom_keys.contains(&KeyCode::ShiftLeft)
            || self
                .client
                .mobile
                .custom_keys
                .contains(&KeyCode::ShiftRight)
    }
    pub(in crate::game) fn mobile_control_down(&self) -> bool {
        self.client.mobile.ui.modifier_latched(KeyCode::ControlLeft)
            || self
                .client
                .mobile
                .custom_keys
                .contains(&KeyCode::ControlLeft)
            || self
                .client
                .mobile
                .custom_keys
                .contains(&KeyCode::ControlRight)
    }
    fn mobile_click_feedback(&mut self, phase: TouchPhase) {
        // Drain on every event, even when a swipe activated a custom binding.
        if std::mem::take(&mut self.client.mobile.controls.clicked)
            && (!cfg!(target_os = "ios") || phase == TouchPhase::Started)
        {
            self.client.audio.0.play_button_click();
            self.android_touch_haptic(10);
        }
    }
    /// The options' touch settings as the controls use them. With `save`, they are written when
    /// they changed since last written: once when a slider is let go (`Event::Changed`), not at
    /// every step of its drag.
    ///
    /// Every slider's drag comes here (`Event::SliderDrag`), several times a frame, the graphics
    /// sliders as much as the controls' own. Writing the layout puts ~37 KB on shared storage after
    /// reading the default one back, ~50 ms a time on a POCO F6 Pro: the touch events that queued
    /// behind each write kept the game frozen for as long as a finger moved any slider, 0.1 to 3.5 s.
    /// Starling: what a held Attack button does this frame; the attack trigger's value while
    /// it is held (None: the button is up, the trigger is whatever else made it). The rules are
    /// `pocket::AttackHold`'s.
    fn attack_hold_step(&mut self, lp: &mut crate::game::ClientTurn, held: bool) -> Option<f32> {
        let now = Instant::now();
        if !held {
            if self.client.mobile.attack_hold.up(now) && self.client.screen == Screen::Playing {
                self.remote_start_attack(lp);
            }
            return None;
        }
        let target = self.held_attack_target(lp);
        // The recharge the attack indicator shows (`hand_strength`): `attack_ticks` counts in a
        // world this game simulates itself and nowhere else, and read here it never said
        // "recharged", so a hold hit once and no more.
        let recharged = self.legacy_rules()
            || self.client.hand_strength.scale(0.5, self.main_hand_attack_speed(lp)) >= 1.0;
        let pace = self.hold_attack_pace();
        let step = self.client.mobile
            .attack_hold
            .down_paced(now, target, recharged, pace);
        if step.hit {
            self.remote_start_attack(lp);
        }
        Some(if step.mine { 1.0 } else { 0.0 })
    }
    /// Starling: "Hold Attack speed": the time from one hit to the next a held Attack keeps on
    /// another's server (a multiplayer server, a friend's LAN world), where the setting is for
    /// Hypixel, whose fights don't use the recharge. None: it waits for the recharge, as it does
    /// in the player's own worlds (single player, a LAN world they host), whose fights use it.
    fn hold_attack_pace(&self) -> Option<std::time::Duration> {
        let elsewhere = self.client.remote.is_some() && self.client.integrated.is_none();
        if !elsewhere {
            return None;
        }
        sunrise_client::android_controls::pocket::hold_rate_gap(
            self.client.mobile.controls.settings.hold_attack_rate,
        )
    }
    /// Starling: a use of the Use mapping is about to act. `repeat`: it is the repeat of a
    /// button that is still held, not a press. A press chooses its side anew. A repeat with a
    /// block in hand keeps to the side of the hold's first block (`pocket::PlaceHold`): false
    /// when the crosshair is on another side, and then nothing at all is used this tick, so
    /// what the other hand holds is not used in the block's place.
    ///
    /// Only for the touch controls and only for blocks: a tool swept over the ground, a mouse
    /// and a controller act as they always did.
    pub(in crate::game) fn place_hold_step(&mut self, lp: &mut crate::game::ClientTurn, repeat: bool) -> bool {
        // Starling: the Bridge button: a block goes on the bridge's side and nowhere else, at
        // the press as at each repeat (never on top of the block stood on, which the crosshair
        // is on until the player comes to its edge). What else a hand holds is left alone.
        if let Some(bridge) = self.client.mobile.bridge {
            if self.block_in_hand(lp) && self.pick_entity_hit(lp).is_none() {
                return self.pick(lp).is_some_and(|hit| hit.face == bridge.face);
            }
            return true;
        }
        if !repeat {
            self.client.mobile.place_hold.reset();
            return true;
        }
        if !self.touch_shown() || !self.client.mobile.controls.settings.place_one_way {
            return true;
        }
        if !self.block_in_hand(lp) || self.pick_entity_hit(lp).is_some() {
            return true;
        }
        self.pick(lp)
            .is_none_or(|hit| self.client.mobile.place_hold.allows(hit.face))
    }
    /// A block in either hand.
    fn block_in_hand(&self, lp: &crate::game::ClientTurn) -> bool {
        self.held(&lp.common)
            .into_iter()
            .chain(lp.common.pl.offhand.as_ref())
            .any(|s| self.items().get(&s.item).is_some_and(|i| i.block.is_some()))
    }
    /// Starling: the Bridge button holds the view (for the gyroscope, and crouch).
    pub(in crate::game) fn bridging(&self) -> bool {
        self.client.mobile.bridge.is_some()
    }
    /// Starling: while the Bridge button is on, the eighths of a turn its view is to the right
    /// of straight back along the bridge: the movement keys turn as many to the left, so pulling
    /// the stick back walks straight along the bridge (`sprint::Keys::turned`).
    pub(in crate::game) fn bridge_turn(&self) -> Option<i32> {
        self.client.mobile.bridge.map(|b| b.turn)
    }
    /// Starling: the Bridge button (`pocket::BridgeView`) this frame: a tap (`tapped`) turns
    /// it on, or off. It ends by itself when the player looks elsewhere (a swipe, the server
    /// turning them), dies, leaves the world or its dimension, rides, flies, swims or glides.
    /// While it is on they crouch, given back as soon as they are in play after a screen.
    fn bridge_step(&mut self, lp: &mut crate::game::ClientTurn, tapped: bool) {
        let Some(bridge) = self.client.mobile.bridge else {
            if tapped {
                self.start_bridge(lp);
            }
            return;
        };
        use sunrise_client::android_controls::pocket::turn_to;
        let looked =
            turn_to(bridge.yaw, lp.common.pl.yaw).abs() > 0.01 || (lp.common.pl.pitch - bridge.pitch).abs() > 0.01;
        let stopped = self.bridge_refusal(lp).is_some() || lp.common.lv.dim() != bridge.dim;
        if tapped || looked || stopped {
            self.client.mobile.bridge = None;
            self.sync_toggle(0);
            if lp.common.pl.player.as_ref().is_some() {
                self.bridge_line("Bridge off");
            }
            return;
        }
        if self.client.screen == Screen::Playing && !self.client.keys.held(sunrise_client::actions::Action::Sneak)
        {
            self.sync_toggle(0);
        }
    }
    /// Why the player can't bridge now: None when they can. An empty reason is said nowhere
    /// (no world, or dead).
    fn bridge_refusal(&self, lp: &crate::game::ClientTurn) -> Option<&'static str> {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return Some("");
        };
        if player.health.dead_or_dying() || self.client.screen == Screen::Dead {
            return Some("");
        }
        if self.client.riding.is_some() {
            return Some("Bridge: get out of the vehicle first");
        }
        if player.flying {
            return Some("Bridge: stop flying first");
        }
        use sunrise_sim::pose::Pose;
        if player.swimming || matches!(player.pose, Pose::Swimming | Pose::FallFlying) {
            return Some("Bridge: not while swimming or gliding");
        }
        None
    }
    /// The Bridge button tapped while off: turn the player to bridge the way they face.
    fn start_bridge(&mut self, lp: &mut crate::game::ClientTurn) {
        if let Some(why) = self.bridge_refusal(lp) {
            if !why.is_empty() {
                self.bridge_line(why);
            }
            return;
        }
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        if !player.ground.on_ground {
            self.bridge_line("Bridge: stand on a block first");
            return;
        }
        // The crouch it holds, at the player's own size.
        let crouched = sunrise_client::pose::Pose::Crouching.dimensions(player.scale);
        // Where across the block they stand on they are: its middle is where the crosshair
        // keeps to. The block the game found them standing on, or the one under their middle.
        let at = player.position;
        let below = player
            .ground
            .supporting_block
            .map_or([at.x.floor(), at.z.floor()], |b| {
                [f64::from(b.x), f64::from(b.z)]
            });
        let view = sunrise_client::android_controls::pocket::BridgeView::facing(
            lp.common.pl.yaw,
            f64::from(crouched.width) / 2.0,
            f64::from(crouched.eye_height),
            [at.x - (below[0] + 0.5), at.z - (below[1] + 0.5)],
            lp.common.pl.block_reach,
        );
        if !view.on_side {
            self.bridge_line("Bridge: stand on the block, not over its side");
            return;
        }
        if !view.in_reach {
            self.bridge_line("Bridge: at this size you can't reach the block's side");
            return;
        }
        let turn = sunrise_client::android_controls::pocket::turn_to(lp.common.pl.yaw, view.yaw);
        let tilt = view.pitch - lp.common.pl.pitch;
        self.turn_player(lp, f64::from(turn) / 0.15, f64::from(tilt) / 0.15);
        self.client.mobile.bridge = Some(Bridging {
            face: view.face,
            turn: view.turn,
            yaw: lp.common.pl.yaw,
            pitch: lp.common.pl.pitch,
            dim: lp.common.lv.dim(),
        });
        self.sync_toggle(0);
        self.bridge_line(&format!(
            "Bridging {}: pull the stick back holding Use. Swipe or tap Bridge to stop.",
            view.direction()
        ));
    }
    /// A line of the Bridge button's above the hotbar, on this screen alone.
    fn bridge_line(&mut self, line: &str) {
        self.client.titles
            .set_overlay(sunrise_client::text::Text::literal(line), false);
    }
    /// Starling: a use on the side `face` of a block did something.
    pub(in crate::game) fn place_hold_used(&mut self, face: [i32; 3]) {
        self.client.mobile.place_hold.used(face);
    }
    /// Starling: the Use mapping is up.
    pub(in crate::game) fn place_hold_release(&mut self) {
        self.client.mobile.place_hold.reset();
    }
    /// Starling: the room a bigger hotbar has this frame: the surface in pixels, the HUD's
    /// area in it, pixels to a GUI pixel and pixels to a millimetre (0: the hotbar stays as it
    /// is, as with a mouse or a controller in hand, outside a world, or watching as a spectator).
    /// Starling: tells the touch controls where the game draws the "H" and "..." buttons at the
    /// factory, and the buttons where the player put them (`MenuXform`): drawn and touched with
    /// it this frame.
    fn menu_buttons_sync(&mut self, in_menu: bool) {
        let [w, h] = self.touch_size();
        let b = HudBatch::new([w, h], self.client.settings.gui_scale_inputs());
        let [left, top, ..] = self.button_safe_insets(&b);
        let [x, y, cw, ch] = self.client.mobile.ui.legacy_cluster();
        let tc = &mut self.client.mobile.controls;
        tc.menu_cluster = [
            (x + left) / b.width,
            (y + top) / b.height,
            cw / b.width,
            ch / b.height,
        ];
        tc.sync_menu_buttons();
        self.client.mobile.ui.menu_xform = tc.menu_buttons_xform([b.width, b.height], in_menu);
    }
    fn big_hotbar_room(&self, lp: &crate::game::ClientTurn, shown: bool) -> ([f32; 2], [f32; 4], f32, f32) {
        let [w, h] = self.touch_size();
        let b = HudBatch::new([w, h], self.client.settings.gui_scale_inputs());
        let [left, top, right, bottom] = self.hud_safe_insets(&b);
        let (wide, high) = (b.width - left - right, b.height - top - bottom);
        // The hotbar is sized where the game puts it, not where Raised has moved it to: it is as
        // big wherever it stands. (Fitted where it was dragged, it grew and shrank with the
        // buttons it came near, and a hotbar dragged about changed size under the finger.)
        let area = [left, top, wide, high].map(|v| v * b.scale);
        // An iPhone's screen has 163 points to the inch, an iPad's 132 (the mini's 163 is near
        // enough): the sides of an iPad are nearer each other than a phone's.
        #[cfg(target_os = "ios")]
        let per_mm = {
            let (long, short) = (w.max(h) as f32, w.min(h).max(1) as f32);
            let points = if long / short < 1.6 { 132.0 } else { 163.0 };
            let density = self
                .window
                .as_ref()
                .map_or(0.0, |w| w.scale_factor() as f32);
            points / 25.4 * density
        };
        #[cfg(not(target_os = "ios"))]
        let per_mm = 0.0;
        let in_world = self.client.title.is_none() && lp.common.pl.player.as_ref().is_some() && !lp.common.pl.player.as_ref().is_some_and(|p| p.spectator);
        let per_mm = if shown && in_world { per_mm } else { 0.0 };
        ([w as f32, h as f32], area, b.scale, per_mm)
    }
    pub(in crate::game) fn mobile_options_apply(&mut self, save: bool) {
        if self.client.mobile.controls.settings != self.client.settings.touch {
            self.client.mobile.controls.settings = self.client.settings.touch.clone();
            self.client.mobile.controls.sync_drawer();
            self.client.mobile.touch_unsaved = true;
        }
        self.client.mobile.ui.menu_direct_pointer = self.client.settings.touch.virtual_mouse_hidden;
        self.input_used(lp, self.client.input_mode);
        if save
            && std::mem::take(&mut self.client.mobile.touch_unsaved)
            && let Err(e) = self.client.mobile.controls.settings.save()
        {
            log::warn!("Controls settings: {e}");
        }
    }
    pub(in crate::game) fn mobile_options_open(&mut self) {
        self.mobile_init(lp);
        self.client.settings.touch = self.client.mobile.controls.settings.clone();
        self.client.mobile.controls.sync_drawer();
    }
    fn mobile_init(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.client.mobile.loaded {
            return;
        }
        self.client.mobile.loaded = true;
        self.client.mobile.controls.local_sprint = cfg!(target_os = "ios")
            && self.client.settings.extras.local_tools & sunrise_client_render::extras::local::TOGGLE_SPRINT != 0;
        self.input_used(self.client.input_mode);
        if let Some(w) = &self.client.window.0 {
            sunrise_client::android_control_theme::set_android_dpi(w.scale_factor() as f32);
        }
        self.client.mobile.controls.settings = self.client.settings.touch.clone();
        self.client.mobile.controls.sync_drawer();
        self.client.mobile.ui.menu_direct_pointer = self.client.settings.touch.virtual_mouse_hidden;
        self.client.mobile.ui.goy_in_game_mouse = false;
        self.client.mobile
            .ui
            .refresh_presets_cache(self.client.mobile.controls.settings.control_style);
    }
    pub(in crate::game) fn mobile_keyboard_active(&self) -> bool {
        mobile_platform::active()
    }
    pub(in crate::game) fn mobile_open_editor(&mut self, lp: &mut crate::game::ClientTurn) {
        self.mobile_init(lp);
        self.android_release_touch_keys(lp, true);
        self.client.mobile.controls.open_editor();
        self.capture(lp, false);
    }
    pub(in crate::game) fn mobile_frame(&mut self, lp: &mut crate::game::ClientTurn, events: &dyn super::event_loop::EventLoopCtl) {
        self.mobile_init(lp);
        #[cfg(target_os = "ios")]
        {
            use std::sync::atomic::Ordering;
            if self.client.mobile.ui.floating_menu
                && self.client.mobile.ui.hub_tab == 1
                && self.client.mobile
                    .hub_refresh
                    .is_none_or(|at| at.elapsed().as_millis() >= 200)
            {
                self.client.mobile.hub_refresh = Some(Instant::now());
                self.refresh_hub_shortcuts();
            }
            if self.client.title.is_some()
                && self.client.pending_save.0.is_none()
                && crate::ha_launcher::SAVE_TO_LAUNCHER.swap(false, Ordering::AcqRel)
            {
                crate::ha_launcher::back_to_launcher();
            }
            if crate::ha_launcher::RETURNED.swap(false, Ordering::AcqRel) {
                let path = Self::game_dir().join("sunrise-touch.json");
                self.client.settings.touch = sunrise_client::android_controls::Settings::load_from(&path);
                self.client.mobile.controls.settings = self.client.settings.touch.clone();
                self.client.mobile.ui.menu_direct_pointer = self.client.settings.touch.virtual_mouse_hidden;
                self.client.mobile.controls.sync_drawer();
                // A parked renderer resumes without reading options.txt again.
                // Import launcher choices before the next game-side settings save.
                let saved = sunrise_client::settings::Settings::load(&Self::options_path());
                let changed = self.client.settings.resource_packs != saved.resource_packs;
                self.client.settings.resource_packs = saved.resource_packs;
                self.client.settings.allow_cursor_changes = saved.allow_cursor_changes;
                self.client.settings.max_fps = saved.max_fps;
                self.client.settings.vsync = saved.vsync;
                self.client.settings.horizon = saved.horizon;
                // Saved selections have no runtime rows, dependency notices or mod panels.
                // Do not replace the live inventory with an empty parsed ModList.
                self.client.settings.mods.enabled = saved.mods.enabled;
                self.client.settings.mods.disabled = saved.mods.disabled;
                self.client.settings.mods.keys = saved.mods.keys;
                self.client.settings.mods.wasm_memory_cap_mib = saved.mods.wasm_memory_cap_mib;
                self.client.settings.extras = saved.extras;
                // The launcher's language switch is one of those choices: the labels
                // that name it (the control hub) and the translations both follow it.
                if self.client.settings.language != saved.language {
                    self.client.settings.language = saved.language.clone();
                    self.load_language(&saved.language);
                }
                self.client.mobile.controls.local_sprint =
                    self.client.settings.extras.local_tools & sunrise_client_render::extras::local::TOGGLE_SPRINT != 0;
                // Play can resume an existing game. Discover new content and invalidate
                // deleted/replaced live files before comparing the saved selection.
                self.start_mods();
                let previous_reload = self.common.mods.live;
                self.switch_mods(true);
                let content_reload = previous_reload != self.common.mods.live;
                log::info!(
                    "[Mods] stage=resume disabled={} adapters={:#x} content_reload={content_reload}",
                    self.client.settings.mods.disabled.len(),
                    self.client.settings.extras.local_tools
                );
                self.apply_ui_settings();
                if changed && !content_reload {
                    log::info!(
                        "Launcher return: reloading {} selected packs",
                        self.client.settings.resource_packs.len()
                    );
                    self.reload_packs();
                }
            }
            // The launcher's Mod page asked for a mod's settings page: the game is in
            // front now (the launcher has no game of its own to open it on).
            if !crate::ha_launcher::launcher_next()
                && let Some(id) = crate::ha_launcher::take_open_mod_settings()
            {
                let _ = self.open_native_mod_settings(lp, &id);
            }
            // GameController reports wired and wireless HID through the same API.
            // Recover touch controls after an adapter is removed, even without a key-up.
            let now = Instant::now();
            if self.client.mobile.hid_sample.is_none_or(|(at, _, _)| {
                now.duration_since(at) >= std::time::Duration::from_millis(400)
            }) {
                let mouse = horizon_gamecontroller::mouse_connected();
                let keyboard = horizon_gamecontroller::keyboard_connected();
                if let Some((_, old_mouse, old_keyboard)) = self.client.mobile.hid_sample {
                    if old_mouse && !mouse && self.client.captured {
                        self.capture(false);
                    }
                    if old_keyboard && !keyboard {
                        for key in std::mem::take(&mut self.client.mobile.hardware_keys) {
                            self.android_key_up(key);
                        }
                    }
                    if (old_mouse || old_keyboard)
                        && !mouse
                        && !keyboard
                        && self.client.input_mode == sunrise_client::input_mode::InputMode::KeyboardMouse
                    {
                        self.input_used(sunrise_client::input_mode::InputMode::Touch);
                    }
                }
                self.client.mobile.hid_sample = Some((now, mouse, keyboard));
            }
            if !self.pad_in_menu()
                || !self.client.mobile.ui.virtual_mouse
                || self.common.ui.hide_gui
                || !self.has_touch()
            {
                horizon_gamecontroller::pocket::cursor(0., 0., 0., [0; 2]);
            }
        }
        self.client.mobile.ui.hub_visible = self.client.mobile.controls.settings.show_control_hub;
        self.client.mobile.ui.pause_in_background = self.client.settings.file.bool("pauseOnLostFocus");
        self.client.mobile.ui.utility_offset_y = if self.client.screen == Screen::Playing
            && sunrise_client::accounts::in_game()
            && self
                .client
                .title
                .0
                .as_ref()
                .is_some_and(|t| matches!(t.mode, sunrise_client::title::Mode::Main))
        {
            24.
        } else {
            0.
        };
        self.android_poll_keyboard();
        // Starling: the mods hear the keys the touch controls hold (pocket/touch_mod_keys.rs).
        self.touch_keys_for_mods_frame();
        let now = Instant::now();
        let dt = self
            .client
            .mobile
            .frame_at
            .replace(now)
            .map_or(0., |at| now.duration_since(at).as_secs_f32().min(0.2));
        let in_menu = self.pad_in_menu() || (cfg!(target_os = "ios") && self.catalog_open());
        self.menu_buttons_sync(in_menu);
        // Starling: "Sound on silent": the iPhone's silent switch silences the game or not.
        #[cfg(target_os = "ios")]
        {
            let want = self.client.mobile.controls.settings.sound_on_silent;
            // The app starts as the switch silences it: nothing to do until the player turns it on.
            if (self.client.mobile.silent_applied.replace(want).is_some() || want)
                && !horizon_gamecontroller::audio_session::play_with_silent_switch(want)
            {
                log::warn!("Sunrise: the audio session refused Sound on silent");
            }
        }
        // The F3+F4 switcher opens while F3 is held and picks the mode when F3 is let go: going
        // into it lets go of nothing, else the cancelled F3 closed it the next frame (#461).
        if self
            .client
            .mobile
            .was_in_menu
            .replace(in_menu)
            .is_some_and(|old| old != in_menu)
            && self.client.screen != Screen::GameModeSwitcher
        {
            self.android_release_touch_keys(lp, true);
            self.client.pad.set_touch_state(Default::default());
        }
        let shown = self.touch_shown() || self.client.settings.keypad.enabled;
        let context_use = self.touch_context_use(lp);
        let rocket_boost = self.mobile_rocket_boost(lp);
        let item_use = self.mobile_hold_uses_item(lp);
        let entity_use = self.touch_entity_accepts_use(lp);
        let shield_available = self
            .held(&lp.common)
            .into_iter()
            .chain(lp.common.pl.offhand.as_ref())
            .any(|s| self.blocks_attacks(s).is_some());
        let breaking = self.touch_mining_progress();
        // Voice chat's microphone button: there while voice chat is on, red while muted.
        // (Red or not the moment it is tapped: what is asked for, not the device's state.)
        let (voice_on, mic_live) = (self.client.voice.enabled(), self.client.voice.mic_on());
        // The mods' buttons (game/pocket/mod_keys.rs): in the editor while a mod they are for is
        // in the app, and there while one is on.
        use super::mod_keys::{ADD_WAYPOINT, PUSH_TO_TALK, VOICE_MENU, VOICE_MUTE, ZOOM};
        let local_zoom =
            cfg!(target_os = "ios") && self.client.settings.extras.local_tools & sunrise_client_render::extras::local::ZOOM != 0;
        let zoom_mod = (
            local_zoom || self.mod_button_built(&ZOOM),
            local_zoom || self.mod_button_ready(&ZOOM),
        );
        let voice_menu_mod = (
            self.mod_button_built(&VOICE_MENU),
            self.mod_button_ready(&VOICE_MENU),
        );
        let waypoint_mod = (
            self.mod_button_built(&ADD_WAYPOINT),
            self.mod_button_ready(&ADD_WAYPOINT),
        );
        let mod_voice_on = (self.lan_port().is_some()
            || (self.client.remote.is_some() && self.client.integrated.is_none()))
            && self.mod_button_ready(&VOICE_MUTE);
        if !mod_voice_on {
            self.client.mod_keys.mod_voice_muted = false;
        }
        let mod_voice_muted = self.client.mod_keys.mod_voice_muted;
        let (hotbar_surface, hotbar_area, hotbar_gui, hotbar_per_mm) = self.big_hotbar_room(lp, shown);
        let hotbar_slide = self.raised_shift(sunrise_client::raised::HOTBAR)[0] as f32;
        if in_menu {
            self.client.mobile.hotbar.cancel();
        }
        let tc = &mut self.client.mobile.controls;
        (tc.zoom_in_app, tc.zoom_available) = zoom_mod;
        (tc.waypoints_in_app, tc.waypoints_available) = waypoint_mod;
        tc.auxiliary_only = self.client.settings.keypad.enabled;
        tc.shield_available = shield_available;
        // This edition has voice chat (and native voice mods): its microphone is one of the
        // controls (and the editor's).
        tc.voice_in_app = true;
        tc.voice_available = voice_on || mod_voice_on;
        // The voice menu and push-to-talk: the voice mod's own keys, in a world with others.
        tc.voice_menu_available = voice_menu_mod.1 && mod_voice_on;
        tc.voice_muted = if voice_on { !mic_live } else { mod_voice_muted };
        tc.context_use = tc.settings.contextual_interact && context_use;
        tc.goy_rendered_by_ui = true;
        tc.break_progress = breaking;
        tc.in_menu = in_menu;
        tc.in_inventory = matches!(self.client.screen, Screen::Inventory | Screen::Creative);
        // Shift latched over an inventory ends with it: the next one opens without it.
        if !tc.in_inventory {
            tc.inventory_shift = false;
        }
        let (width, height) = (
            self.client
                .window
                .0
                .as_ref()
                .map_or(1, |w| w.inner_size().width),
            self.client
                .window
                .0
                .as_ref()
                .map_or(1, |w| w.inner_size().height),
        );
        tc.viewport(width, height);
        tc.safe_insets(width, height, crate::android::safe_insets());
        tc.fit_big_hotbar(hotbar_surface, hotbar_area, hotbar_gui, hotbar_per_mm);
        // The Inventory button that stands at the hotbar's end goes along when Raised moves the
        // hotbar sideways.
        if let Some(x) = tc.hotbar_fit.inventory_x.as_mut() {
            *x = (*x + hotbar_slide * hotbar_gui / hotbar_surface[0].max(1.0)).clamp(0.0, 1.0);
        }
        // The Control Hub's "Hotbar Size" shows the size the hotbar has, where one is drawn.
        self.client.mobile.ui.hotbar_slot_mm = (hotbar_per_mm > 0.0).then_some(tc.hotbar_fit.slot_mm);
        let flying = lp.common.pl.player.as_ref().is_some_and(|p| p.flying);
        if shown && flying && !tc.vertical_movement {
            *self.client.vanilla_mappings.toggle_state_mut(0) =
                sunrise_client::keymapping::KeyState::toggle(true, true);
            self.client.keys.remove(&KeyCode::ShiftLeft);
        }
        tc.set_vertical_movement(flying);
        tc.swimming = lp.common.pl.player.as_ref().is_some_and(|p| p.swimming);
        tc.mounted = self.client.riding.is_some();
        tc.sneaking = self.client.keys.raw(&KeyCode::ShiftLeft);
        tc.sprinting = lp.common.pl.player.as_ref().is_some_and(|p| p.sprinting);
        tc.toggle_crouch = self.client.settings.toggle_crouch;
        tc.pad_toggle_sneak = self.client.settings.controller.toggle_sneak;
        tc.update_visibility(shown, dt);
        let editing = tc.editor.is_some() || self.client.mobile.ui.floating_menu;
        let mut state = if in_menu || editing || !self.client.focused {
            sunrise_client::gamepad::PadState::default()
        } else {
            tc.poll_state()
        };
        self.client.mobile.touch_aim = tc.aim.or(self.client.mobile.touch_aim);
        self.client.mobile.touch_shield = shown
            && !in_menu
            && shield_available
            && if tc.settings.shield_button {
                tc.shield_held()
            } else {
                sneak_key || state.held(sunrise_client::gamepad::Button::RightStick)
            };
        if self.client.mobile.touch_shield {
            state.triggers[0] = 1.;
        }
        if tc.aim.is_some() && tc.holding && (tc.holding_use || item_use || entity_use) {
            state.triggers = [1., 0.];
            tc.latch_use();
        }
        let attack_held = tc.attack_button_held() && tc.settings.hold_attack;
        let tap = tc.take_tap();

        let chat = std::mem::take(&mut tc.chat_requested);
        let perspective = std::mem::take(&mut tc.perspective_requested);
        let debug = std::mem::take(&mut tc.debug_requested);
        let settings = std::mem::take(&mut tc.settings_requested);
        let voice = std::mem::take(&mut tc.voice_requested);
        let voice_menu = std::mem::take(&mut tc.voice_menu_requested);
        let ptt = tc.ptt_held();
        let waypoints = std::mem::take(&mut tc.waypoints_requested);
        let add_waypoint = std::mem::take(&mut tc.add_waypoint_requested);
        let bridge_tapped = std::mem::take(&mut tc.bridge_requested);
        // Zoomed while the button says so (tapped on, or a finger on it), in play.
        let zoom = tc.zoom_held() && !in_menu && !editing && self.client.focused;
        if let Some(held_use) = tap {
            // Starling: and with "Hitbox size" the creature the tap just misses.
            if self.attack_finds_entity() && lp.common.pl.using.is_none() && self.client.screen == Screen::Playing
            {
                self.remote_start_attack(lp);
            } else if !held_use && !rocket_boost {
                state.triggers[0] = 1.;
            }
        }
        if let Some(trigger) = self.attack_hold_step(lp, attack_held && !in_menu && !editing) {
            state.triggers[1] = trigger;
        }
        self.client.pad.set_touch_state(state);
        // Starling: the Bridge button: on or off, kept while it may be.
        self.bridge_step(lp, bridge_tapped && shown && !in_menu && !editing);
        self.client.mobile.controls.bridge_on = self.client.mobile.bridge.is_some();
        // The chat and camera buttons act as their mappings, not as the D-pad buttons that held
        // them: Sunrise's controller layout moved chat to D-pad up and the radial menu to right.
        for (requested, action) in [(chat, "key.chat"), (perspective, "key.togglePerspective")] {
            if requested
                && let Err(e) = self
                    .pad_action(lp, action, true)
                    .and_then(|()| self.pad_action(lp, action, false))
            {
                log::warn!("Starling: touch {action}: {e:#}");
            }
        }
        if debug {
            self.debug_key(lp, KeyCode::F3, KeyAction::Press);
            self.debug_key(lp, KeyCode::F3, KeyAction::Release);
        }
        if voice {
            if self.client.voice.enabled() {
                self.voice_toggle_mic();
            } else if mod_voice_on && !in_menu {
                self.client.mod_keys.mod_voice_muted = !self.client.mod_keys.mod_voice_muted;
                self.mod_key_tap(&VOICE_MUTE);
            }
        }
        if voice_menu && mod_voice_on && !in_menu {
            self.mod_key_tap(&VOICE_MENU);
        }
        // Push-to-talk: the voice mod's key down while the button is held, as the keyboard's.
        self.mod_key_hold(
            "touch",
            &PUSH_TO_TALK,
            ptt && mod_voice_on && !in_menu && !editing && self.client.focused,
        );
        self.mod_key_hold("touch", &ZOOM, zoom);
        if waypoints && !in_menu {
            self.mod_key_tap(&super::mod_keys::WAYPOINTS);
        }
        if add_waypoint && !in_menu {
            self.mod_key_tap(&ADD_WAYPOINT);
        }
        if settings {
            self.client.mobile.ui.floating_menu = false;
            self.open_options(lp, self.client.title.0.is_some());
            self.capture(lp, false);
        }

        self.android_custom_events(lp);
        self.android_virtual_mouse_clicks(lp, events);
        let ticking =
            self.client.title.0.is_none() && self.client.screen == Screen::Playing && !self.common.pause;
        for token in std::mem::take(&mut self.client.mobile.late_custom_releases) {
            if !ticking || self.client.mobile.custom_pressed_at.get(&token) != Some(&self.common.ticks) {
                self.android_dispatch_custom_token(lp, &token, false);
            } else {
                self.client.mobile.late_custom_releases.push(token);
            }
        }
        self.touch_gyro(lp);
    }
    /// Starling, iOS: the virtual mouse's pointer again, over the title's own cards, which
    /// are drawn after it (`draw_phone_offers`): it showed under them, where it could not be
    /// aimed at their buttons.
    #[cfg(target_os = "ios")]
    pub(in crate::game) fn draw_pointer_over_cards(&self, b: &mut HudBatch) {
        if !self.title_card_open() {
            return;
        }
        // The full-screen catalog covers the ordinary HUD pass.
        if self.catalog_open()
            && self.has_touch()
            && !self.common.ui.hide_gui
            && self.client.mobile.controls.in_menu
            && self.client.mobile.controls.editor.is_none()
        {
            self.client.mobile.controls.draw(b, &self.client.gui.atlas);
        }
        if self.client.input_mode == sunrise_client::input_mode::InputMode::KeyboardMouse {
            self.draw_ios_pointer(b);
            return;
        }
        if !self.client.mobile.ui.virtual_mouse || !self.has_touch() {
            return;
        }
        if self.native_pointer(b) {
            return;
        }
        let [x, y] = self.interface_origin();
        sunrise_client::android_control_ui::draw_pointer(
            b,
            &self.client.gui.atlas,
            (self.client.cursor.0 + x, self.client.cursor.1 + y),
            self.client.mobile.controls.settings.virtual_mouse_pointer_scale,
            self.client.mobile.controls.settings.pointer_hotspot,
        );
    }

    #[cfg(target_os = "ios")]
    fn native_pointer(&self, b: &HudBatch) -> bool {
        let [x, y] = self.interface_origin();
        let cfg = &self.client.mobile.controls.settings;
        let size = (b.height * 0.052).clamp(12., 15.5) * cfg.virtual_mouse_pointer_scale;
        horizon_gamecontroller::pocket::cursor(
            (self.client.cursor.0 + x) / b.width.max(1.),
            (self.client.cursor.1 + y) / b.height.max(1.),
            size / b.height.max(1.),
            cfg.pointer_hotspot,
        )
    }

    pub(in crate::game) fn mobile_draw(&self, b: &mut HudBatch) {
        use sunrise_client::android_control_ui as ui;
        if !self.has_touch()
            && !self.client.settings.keypad.enabled
            && self.client.mobile.controls.editor.is_none()
            && !self.client.mobile.ui.floating_menu
        {
            return;
        }
        if self.client.chat_ui.hide_gui
            && self.client.mobile.controls.editor.is_none()
            && !self.client.mobile.ui.floating_menu
        {
            return;
        }
        let tc = &self.client.mobile.controls;
        // Starling: the Rec button's recording view: the top bar ("...", Rec, Mouse, Back)
        // and the hub's "H" draw nothing, over a world or over a menu's own buttons; the
        // touch buttons themselves answer to `TouchControls::visible`, which is false for
        // every one of them off a menu. A menu keeps its buttons: they are needed to leave.
        let recording = self.client.mobile.ui.recording_hidden;
        let menu_now = self.pad_in_menu();
        // Starling: while editing, only Sunrise Android's editor draws. `TouchControls::draw`
        // would add Sunrise's own editor (Done, Grid, Add buttons...) under its canvas, seen
        // through it but never reached by a touch.
        if tc.editor.is_none() {
            // Not before `mobile_frame` has set the controls' menu state for this screen, and
            // not off a world: the handoff from the loading screen to the title has no screen
            // and no player for a few frames, and drew the in-world controls over it.
            if controls_drawn(
                self.pad_in_menu(),
                tc.in_menu,
                self.client.screen == Screen::Playing && lp.common.pl.player.is_some(),
            ) {
                tc.draw(b, &self.client.gui.atlas);
            }
            if !recording || menu_now {
                ui::draw_goy_hud(
                    tc,
                    b,
                    &self.client.gui.atlas,
                    self.pad_in_menu(),
                    self.client.mobile.ui.virtual_mouse,
                );
            }
            let insets = self.button_safe_insets(b);
            let area = hud_room::HudArea::begin(b, insets);
            note_hub_layout(
                "draw",
                b.scale,
                insets,
                b.width,
                self.client.mobile.ui.utility_offset_y,
            );
            if !recording || menu_now {
                self.client.mobile.ui.draw(b, &self.client.gui.atlas, self.pad_in_menu());
            }
            if !recording {
                self.client.mobile
                    .ui
                    .draw_floating_menu(b, &self.client.gui.atlas, &tc.settings);
            }
            area.finish(b);
        }
        ui::draw_hud_editor(tc, b, &self.client.gui.atlas, &tc.settings.preset_id, None);
        self.client
            .mobile
            .ui
            .draw_keyboard(b, &self.client.gui.atlas);
        if self.client.mobile.ui.virtual_mouse {
            let [x, y] = self.interface_origin();
            #[cfg(target_os = "ios")]
            if self.native_pointer(b) {
                return;
            }
            ui::draw_pointer(
                b,
                &self.client.gui.atlas,
                (self.client.cursor.0 + x, self.client.cursor.1 + y),
                tc.settings.virtual_mouse_pointer_scale,
                tc.settings.pointer_hotspot,
            );
        }
    }
    pub(in crate::game) fn mobile_touch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        t: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) {
        self.mobile_init(lp);
        // A previous finger may have left via an early return or a screen switch.
        #[cfg(target_os = "ios")]
        {
            self.client.mobile.controls.clicked = false;
        }
        let [w, h] = self.touch_size();
        if self.touch_menu_owns(t.id) {
            self.android_menu_touch(lp, t, events, id);
            return;
        }
        let mut b = HudBatch::new([w, h], self.client.settings.gui_scale_inputs());
        let p = [t.location.x as f32 / b.scale, t.location.y as f32 / b.scale];
        let n = [
            t.location.x as f32 / w.max(1) as f32,
            t.location.y as f32 / h.max(1) as f32,
        ];
        // Starling: the recording view (the Rec button): the corner the touch buttons were
        // in brings them back, a tap there is the only one they take. Everything else is
        // theirs to the world again: the camera turns under a finger as with F1's HUD hidden,
        // and no button is under one. A menu keeps its own buttons (`touch_menu_owns` above
        // and `pad_in_menu` in what follows): they are needed to leave it.
        let recording = self.client.mobile.ui.recording_hidden;
        if recording
            && t.phase == TouchPhase::Started
            && !self.pad_in_menu()
            && p[0] < 120.0
            && p[1] < 70.0
        {
            self.client.mobile.ui.recording_hidden = false;
            self.client.mobile.controls.recording_hidden = false;
            self.client.audio.0.play_button_click();
            self.android_touch_haptic(10);
            return;
        }
        if self.client.mobile.controls.editor.is_some() {
            sunrise_client::android_control_ui::touch_hud_editor(
                &mut self.client.mobile.controls,
                &mut b,
                &self.client.gui.atlas,
                t.id,
                n,
                t.phase == TouchPhase::Started,
                matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
            );
            self.client.settings.touch = self.client.mobile.controls.settings.clone();
            self.mobile_click_feedback(t.phase);
            return;
        }
        if t.phase == TouchPhase::Started
            && (!recording || self.pad_in_menu())
            && let Some(out) = self.client.mobile.ui.keyboard_touch(&mut b, &self.client.gui.atlas, p)
        {
            self.android_preset_typing(&out);
            return;
        }
        // Hidden for a recording, the hub and the top bar take no touches off a menu; over a
        // menu they still do, so Mouse and Back stay reachable.
        if !recording || self.pad_in_menu() {
            match self.android_aux_touch(t, events, id) {
                Ok(true) => {
                    // Starling: which touch this ate (the reports say "clicks but nothing
                    // opens": a tap this consumes never reaches the menu behind it).
                    log::debug!(
                        "Sunrise: touch {:?} at ({:.0},{:.0}) eaten by aux controls",
                        t.phase,
                        t.location.x,
                        t.location.y
                    );
                    self.mobile_click_feedback(t.phase);
                    return;
                }
                Err(e) => {
                    log::warn!("Touch: {e}");
                    return;
                }
                _ => {}
            }
        }
        if t.phase == TouchPhase::Started
            && !recording
            && self.orbital_hud_touch([b.width, b.height], p)
        {
            self.client.mobile.controls.ignore(t.id);
            self.client.audio.0.play_button_click();
            self.android_touch_haptic(10);
            return;
        }
        let in_menu = self.pad_in_menu() || (cfg!(target_os = "ios") && self.catalog_open());
        self.client.mobile.controls.in_menu =
            in_menu && !(self.client.screen == Screen::Options && self.options_waiting_for_key());
        let in_inventory = matches!(self.client.screen, Screen::Inventory | Screen::Creative);
        // The controls drawn over a container take their touches: every one with the inventory
        // controls on, and else the ones the MCPE style shows there anyway, Sneak (Shift-click)
        // and Inventory (#168, #235: the Shift button was drawn and a tap went through it).
        let shown_over_container = self.client.mobile.controls.settings.inventory_controls
            || self.client.mobile.controls.control_at(n).is_some_and(|c| {
                matches!(
                    c,
                    sunrise_client::android_controls::Control::Sneak
                        | sunrise_client::android_controls::Control::Inventory
                )
            });
        let inventory_control = shown_over_container
            && matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && (self.client.mobile.controls.owns_pointer(t.id)
                || (t.phase == TouchPhase::Started && self.client.mobile.controls.control_at_point(n)));
        // Over an inventory, Sneak latches Shift and Inventory closes it, with or without the
        // walk controls (the MCPE layout shows both there either way).
        let inventory_pair = in_inventory
            && t.phase == TouchPhase::Started
            && self.client.mobile.controls.custom_at(n).is_none();
        if inventory_pair
            && self.client.mobile.controls.control_at(n)
                == Some(sunrise_client::android_controls::Control::Sneak)
        {
            self.client.mobile.controls.inventory_shift ^= true;
            self.client.mobile.controls.ignore(t.id);
            self.client.audio.0.play_button_click();
            self.android_touch_haptic(10);
            return;
        }
        if inventory_pair
            && !inventory_control
            && self.client.mobile.controls.control_at(n)
                == Some(sunrise_client::android_controls::Control::Inventory)
        {
            self.client.mobile.controls.ignore(t.id);
            let _ = self.pad_back();
            return;
        }
        #[cfg(target_os = "ios")]
        let catalog_button = self.catalog_open()
            && t.phase == TouchPhase::Started
            && self.client.mobile.controls.control_at_point(n);
        #[cfg(not(target_os = "ios"))]
        let catalog_button = false;
        let menu_custom = in_menu
            && (self.client.mobile.controls.owns_pointer(t.id)
                || (t.phase == TouchPhase::Started && self.client.mobile.controls.custom_at(n).is_some()));
        if (menu_custom || inventory_control || catalog_button)
            && self.client.mobile.controls.menu_update(
                t.id,
                n,
                t.phase == TouchPhase::Started,
                matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
            )
        {
            self.android_custom_events();
            self.mobile_click_feedback(t.phase);
            return;
        }
        if inventory_control
            && t.phase == TouchPhase::Started
            && self.client.mobile.controls.custom_at(n).is_none()
        {
            use sunrise_client::android_controls::Control as C;
            if let Some(c) = self.client.mobile.controls.control_at(n)
                && !matches!(c, C::Debug | C::Settings | C::Perspective)
            {
                self.client.mobile.controls.ignore(t.id);
                if matches!(c, C::Inventory | C::Pause) {
                    let _ = self.pad_back();
                }
                return;
            }
        }
        if self.client.mobile.controls.consume_ignored(
            t.id,
            matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
        ) {
            return;
        }
        if in_menu {
            if !self.client.mobile.ui.virtual_mouse
                && !self.has_shift_down()
                && self.slot_touch_event(lp, events, id, t)
            {
                // A tap on a slot decides the keyboard as a tap beside the text field does: an
                // item tapped after typing in a search puts it away.
                self.keyboard_after_tap(lp, t, [t.location.x as f32, t.location.y as f32]);
                return;
            }
            self.android_menu_touch(lp, t, events, id);
            return;
        }
        let [left, top, right, bottom] = self.hud_safe_insets(&b);
        // Starling: the finger that landed on the hotbar picks the slot in its column for as
        // long as it stays down, so a thumb slides to the slot it wants and lifts. Every event
        // of that finger ends here; no other finger's does (`pocket::HotbarSlide`).
        let started = t.phase == TouchPhase::Started;
        let ended = matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled);
        let zoom = self.client.mobile.controls.hotbar_fit.zoom;
        // Raised may have moved the hotbar: the finger is read where the hotbar was before.
        let in_hotbar =
            self.raised_unshifted(sunrise_client::raised::HOTBAR, [p[0] - left, p[1] - top]);
        let slot_at = |sliding: bool| {
            sunrise_client::android_controls::pocket::hotbar_slot_at(
                b.width - left - right,
                b.height - top - bottom,
                zoom,
                // What is under the hotbar, down to the screen's edge, is the margin the HUD keeps
                // there (a little more for the finger's width).
                bottom + 2.0,
                in_hotbar,
                sliding,
            )
        };
        let landed = if started && self.client.mobile.controls.hotbar_takes(n) {
            slot_at(false)
        } else {
            None
        };
        let column = slot_at(true).unwrap_or(lp.common.pl.selected);
        if let Some(slot) = self.client.mobile
            .hotbar
            .touch(t.id, started, ended, landed, column)
        {
            // A thumb that slides feels each slot it comes to.
            if slot != lp.common.pl.selected {
                self.android_touch_haptic(10);
            }
            lp.common.pl.selected = slot;
            return;
        }
        if !self.client.captured && self.client.focused {
            self.capture(lp, true);
        }
        self.client.mobile.controls.projectile_crosshair = self
            .held(&lp.common)
            .into_iter()
            .chain(lp.common.pl.offhand.as_ref())
            .any(|s| sunrise_client::android_controls::projectile_crosshair(&s.item));
        self.client.mobile.controls.hold_uses_item = self.mobile_hold_uses_item(lp);
        let delta = self.client.mobile.controls.update(
            t.id,
            n,
            t.phase == TouchPhase::Started,
            matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
        );
        #[cfg(target_os = "ios")]
        self.mobile_click_feedback(t.phase);
        let turn = sunrise_client::android_controls::camera_delta_with_mouse(
            delta,
            w,
            h,
            &self.client.mobile.controls.settings,
            self.client.settings.sensitivity as f32,
            self.client.settings.invert_x,
            self.client.settings.invert_y,
            // Sunrise retired its mods' zoom (`native_zoom`): mods scale turning through
            // `CalculatePlayerTurn` now, which a touch's turn doesn't go through.
            1.0,
        );
        if self.client.mobile.ui.virtual_mouse {
            let speed = self
                .client
                .mobile
                .controls
                .settings
                .virtual_mouse_sensitivity
                .clamp(0.25, 4.);
            self.client.cursor = (
                (self.client.cursor.0 + delta[0] * b.width * speed).clamp(0., b.width),
                (self.client.cursor.1 + delta[1] * b.height * speed).clamp(0., b.height),
            );
        }
        // Starling: steering from a held Attack button turns slower while the crosshair is on
        // a creature, so a thumb stays on it. Nothing turns the view for the player.
        let on_creature = self.client.mobile.attack_hold.held() && {
            use sunrise_client::android_controls::pocket::HoldTarget as Target;
            matches!(
                self.held_attack_target(lp),
                Target::Monster(_) | Target::Living(_)
            )
        };
        let turn = if on_creature {
            turn.map(|v| v * ON_TARGET_TURN)
        } else {
            turn
        };
        if turn != [0., 0.] {
            self.client.tutorial.mouse(turn[0] as f64, turn[1] as f64);
            self.turn_player(lp, lp, turn[0] as f64 / 0.15, turn[1] as f64 / 0.15);
        }
        self.android_custom_events(lp);
    }
    pub(in crate::game) fn mobile_layout_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
    ) -> Result<Option<serde_json::Value>> {
        self.mobile_init(lp);
        match words.get(1).copied() {
            Some("edit") => self.mobile_open_editor(lp),
            Some("done") => {
                self.client.mobile.controls.editor = None;
                self.client.mobile.controls.settings.save()?;
            }
            Some("reset") => {
                self.client.mobile.controls.settings = Default::default();
                self.client.mobile.controls.settings.save()?;
            }
            None => {}
            Some(other) => return Err(format!("unknown touch-layout action: {other}").into()),
        }
        self.client.settings.touch = self.client.mobile.controls.settings.clone();
        Ok(Some(
            serde_json::json!({"ok":true,"editing":self.client.mobile.controls.editor.is_some(),"layout":self.client.mobile.controls.settings}),
        ))
    }

    fn android_label_typing(&mut self, out: &Output) -> bool {
        let controls = &mut self.client.mobile.controls;
        let Some(ed) = controls.editor.as_mut() else {
            return false;
        };
        if !ed.editing_label {
            return false;
        }
        let Some(idx) = ed.selected_custom else {
            ed.editing_label = false;
            return false;
        };
        if ed.key_picker {
            ed.editing_label = false;
            return false;
        }
        let Some(btn) = controls.settings.custom_buttons.get_mut(idx) else {
            ed.editing_label = false;
            return false;
        };
        let mut done = false;
        match out {
            Output::Text(t) => {
                for ch in t.chars() {
                    let ok = ch.is_alphanumeric() || ch.is_ascii_graphic() || ch == ' ';
                    if ok && btn.custom_label.chars().count() < 12 {
                        btn.custom_label.push(ch);
                    }
                }
            }
            Output::Backspace | Output::Key(KeyCode::Backspace) => {
                btn.custom_label.pop();
            }
            Output::Enter | Output::Close | Output::Key(KeyCode::Enter | KeyCode::Escape) => {
                done = true;
            }
            _ => {}
        }
        if done {
            ed.editing_label = false;
            let _ = controls.settings.save();
        }
        true
    }
    fn android_show_keyboard(&mut self, lp: &mut crate::game::ClientTurn) {
        if self
            .client
            .mobile
            .controls
            .editor
            .as_ref()
            .is_some_and(|e| e.editing_label)
        {
            let empty = String::new();
            mobile_platform::show(&empty);
        } else if let Some(ed) = &self.client.mobile.controls.editor {
            mobile_platform::show(if ed.editing_save_desc {
                &ed.save_desc_input
            } else {
                &ed.save_name_input
            });
        } else if let Some(dlg) = &self.client.mobile.ui.preset_dialog {
            mobile_platform::show(if dlg.editing_desc {
                &dlg.desc_input
            } else {
                &dlg.name_input
            });
        } else {
            self.touch_request_keyboard(lp);
        }
    }
    /// A key of the phone's keyboard. Sunrise took the controller's on-screen keyboard out (its
    /// `pad_osk_output`), so text goes in as the input method's (`ime_commit`, which offers it to
    /// the focused field), and Backspace and Enter as typed keys (`control_key_tap`, which every
    /// screen, prompt and editor takes). Close has no keyboard of the game's to close.
    fn mobile_osk_output(&mut self, lp: &mut crate::game::ClientTurn, out: Output) {
        match out {
            Output::Text(s) => self.ime_commit(lp, &s),
            Output::Backspace => self.control_key_tap(KeyCode::Backspace),
            Output::Enter => self.control_key_tap(KeyCode::Enter),
            Output::Close => {}
            Output::Key(k) => {
                self.control_key_tap(k);
                self.client.keys.remove(&k);
                self.client.physical_keys.remove(&k);
            }
        }
    }
    fn android_poll_keyboard(&mut self, lp: &mut crate::game::ClientTurn) {
        self.android_custom_events(lp);
        self.android_sync_pointer(lp);
        if let Some(ed) = &mut self.client.mobile.controls.editor
            && std::mem::take(&mut ed.keyboard_request)
        {
            self.android_show_keyboard(lp);
        }
        for out in mobile_platform::poll() {
            let captured = if self.client.mobile.controls.editor.is_some() {
                match &out {
                    Output::Text(t) => self.client.mobile.controls.capture_custom_text(t),
                    Output::Key(k) => self.client.mobile.controls.capture_custom_key_code(*k),
                    Output::Backspace => self
                        .client
                        .mobile
                        .controls
                        .capture_custom_key_code(KeyCode::Backspace),
                    Output::Enter => self
                        .client
                        .mobile
                        .controls
                        .capture_custom_key_code(KeyCode::Enter),
                    Output::Close => false,
                }
            } else {
                false
            };
            if captured {
                mobile_platform::hide();
                continue;
            }
            let token = match &out {
                Output::Text(t) => self.client.mobile.ui.capture_custom_input_text(t),
                Output::Key(k) => self.client.mobile.ui.capture_custom_input_key(*k),
                _ => None,
            };
            if let Some(token) = token {
                self.android_custom_token_tap(lp, &token);
                mobile_platform::hide();
                continue;
            }
            if self.android_preset_typing(&out) {
                continue;
            }
            self.mobile_osk_output(lp, out);
        }
    }

    /// A custom binding still owns this key until its last touch is released.
    pub(super) fn android_custom_key_held(&self, key: KeyCode) -> bool {
        self.client
            .mobile
            .controls
            .held_custom_tokens()
            .chain(
                self.client
                    .mobile
                    .late_custom_releases
                    .iter()
                    .map(String::as_str),
            )
            .any(|token| {
                if let Some(mapping) = token.strip_prefix("action:") {
                    sunrise_client::keybinds::key_code(
                        sunrise_client::keybinds::KeyBinds::default_of(mapping),
                    ) == Some(key)
                } else {
                    sunrise_client::keybinds::key_code(token).is_some_and(|physical| {
                        physical == key
                            || self
                                .client
                                .settings
                                .keys
                                .translate_all(physical)
                                .contains(&Ok(key))
                    })
                }
            })
    }
    pub(super) fn android_custom_mouse_held(&self, button: MouseButton) -> bool {
        self.client
            .mobile
            .controls
            .held_custom_tokens()
            .chain(
                self.client
                    .mobile
                    .late_custom_releases
                    .iter()
                    .map(String::as_str),
            )
            .any(|token| {
                if let Some(mapping) = token.strip_prefix("action:") {
                    sunrise_client::keybinds::mouse_button(
                        sunrise_client::keybinds::KeyBinds::default_of(mapping),
                    ) == Some(button)
                } else if sunrise_client::keybinds::mouse_button(token) == Some(button) {
                    true
                } else {
                    sunrise_client::keybinds::key_code(token).is_some_and(|physical| {
                        self.client
                            .settings
                            .keys
                            .translate_all(physical)
                            .contains(&Err(button))
                    })
                }
            })
    }
    pub(super) fn android_custom_events(&mut self, lp: &mut crate::game::ClientTurn) {
        for (name, down) in self.client.mobile.controls.key_events() {
            self.android_custom_token_edge(lp, &name, down);
        }
    }

    pub(super) fn android_custom_token_edge(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        token: &str,
        down: bool,
    ) {
        let ticking = self.client.title.0.is_none()
            && self.client.screen == Screen::Playing
            && !self.common.pause
            && !self.pad_in_menu();
        if down {
            if let Some(i) = self
                .client
                .mobile
                .late_custom_releases
                .iter()
                .position(|t| t == token)
            {
                let prev = self.client.mobile.late_custom_releases.remove(i);
                self.android_dispatch_custom_token(lp, &prev, false);
            }
            self.client
                .mobile
                .custom_pressed_at
                .insert(token.to_owned(), self.common.ticks);
        } else if ticking && self.client.mobile.custom_pressed_at.get(token) == Some(&self.common.ticks) {
            if !self
                .client
                .mobile
                .late_custom_releases
                .iter()
                .any(|t| t == token)
            {
                self.client
                    .mobile
                    .late_custom_releases
                    .push(token.to_owned());
            }
            return;
        }
        self.android_dispatch_custom_token(lp, token, down);
    }

    pub(super) fn android_custom_token_tap(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        token: &str,
    ) {
        self.android_custom_token_edge(lp, token, true);
        if token != "mouse.virtual.toggle"
            && token != "mouse.scroll.up"
            && token != "mouse.scroll.down"
        {
            self.android_custom_token_edge(lp, token, false);
        }
    }

    pub(super) fn android_dispatch_custom_token(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        name: &str,
        down: bool,
    ) {
        self.client.last_input = Instant::now();
        self.client.pad.in_use = true;
        if down && !self.pad_in_menu() && !self.client.captured && self.client.focused {
            self.capture(lp, true);
        }
        if self.client.screen == Screen::Options && self.options_waiting_for_key() {
            if !down {
                return;
            }
            if let Some(mapping) = name.strip_prefix("action:") {
                let default = sunrise_client::keybinds::KeyBinds::default_of(mapping);
                if let Some(key) = sunrise_client::keybinds::key_code(default) {
                    let _ = self.options_key(lp, key, None);
                } else if let Some(button) = sunrise_client::keybinds::mouse_button(default) {
                    let _ = self.options_bind_mouse(lp, button);
                }
                return;
            }
            if let Some(button) = sunrise_client::keybinds::mouse_button(name) {
                let _ = self.options_bind_mouse(lp, button);
                return;
            }
            if let Some(key) = sunrise_client::keybinds::key_code(name) {
                let _ = self.options_key(lp, key, None);
                return;
            }
        }
        if let Some(mapping) = name.strip_prefix("action:") {
            if mapping == "key.sneak" || mapping == "key.sprint" {
                let slot = usize::from(mapping == "key.sprint");
                let key = [KeyCode::ShiftLeft, KeyCode::ControlLeft][slot];
                // Starling: and the mods hear it (pocket/touch_mod_keys.rs).
                self.touch_key_for_mods(key, down);
                if down {
                    self.client.mobile.custom_keys.insert(key);
                    self.client.physical_keys.insert(key);
                    self.client.keys.insert(key);
                } else {
                    self.client.mobile.custom_keys.remove(&key);
                    self.client.physical_keys.remove(&key);
                    self.client.keys.remove(&key);
                }
                self.touch_set_toggle(slot, down);
                if slot == 1
                    && !down
                    && let Some(player) = lp.common.pl.player.as_mut()
                {
                    player.sprinting = false;
                }
                return;
            }
            if self.pad_in_menu()
                && down
                && mapping == "key.inventory"
                && matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            {
                let _ = self.pad_back();
                return;
            }
            // On an inventory the action's key goes where a keyboard's would, the screen first: a
            // hotbar key over a slot moves its stack there, Drop throws it. Its mapping alone
            // never reached the screen (an inventory's hotbar keys did nothing, 29/11). Only
            // there (`action_key_reaches_screen`).
            if action_key_reaches_screen(self.client.screen, self.client.title.0.is_some())
                && let Some(key) =
                    sunrise_client::keybinds::key_code(self.client.settings.keys.get(mapping))
            {
                if down {
                    let _ = self.control_key_down(key);
                } else {
                    self.control_key_up(key);
                }
                return;
            }
            let default = sunrise_client::keybinds::KeyBinds::default_of(mapping);
            let result = if let Some(key) = sunrise_client::keybinds::key_code(default) {
                self.mobile_mapped_key(lp, key, down, key)
            } else if let Some(button) = sunrise_client::keybinds::mouse_button(default) {
                self.android_custom_button(button, down)
            } else {
                Ok(())
            };
            if let Err(error) = result {
                log::warn!("Custom touch action: {error}");
            }
            if !cfg!(target_os = "ios") && down && self.client.screen == Screen::Chat {
                self.android_show_keyboard();
            }
            return;
        }
        if let Some(button) = sunrise_client::keybinds::mouse_button(name) {
            if let Err(error) = self.android_custom_button(button, down) {
                log::warn!("Custom mouse button: {error}");
            }
            return;
        }
        if let Some(wheel) = scroll_button_wheel(name) {
            // Starling: one wheel notch, through what the mouse wheel goes through
            // (game.rs's scroll and `hotbar_step`): a mod made for the old hooks
            // (`native_wheel`), then a mod's `MouseScrolling` (LiteMiner turns its shape
            // there), may take it before the hotbar does. Up is the wheel's +1, the slot
            // before; down its -1, the slot after (both used to go to the slot before).
            if down {
                if self.screen_mouse_scrolled([0.0, wheel]) {
                    return;
                }
                let notch = if wheel > 0.0 { 1 } else { -1 };
                if self.hotbar_takes_wheel() {
                    if self.native_wheel_event(wheel as f32)
                        || self.hotbar_scroll_canceled([0.0, wheel], [0, notch])
                    {
                        return;
                    }
                    let next = sunrise_client::mouse::ScrollWheelHandler::next_selection(
                        wheel,
                        lp.common.pl.selected as i32,
                        9,
                    );
                    lp.common.pl.selected = next as usize;
                } else {
                    // Upstream 1.1.5: with a screen open the wheel scrolls it, one
                    // step at the pointer — the wheel buttons' menus.
                    self.android_screen_wheel(wheel as f32);
                }
            }
            return;
        }
        if name == "mouse.look" {
            return;
        }
        if name == "mouse.virtual.toggle" {
            if down {
                if !self.client.mobile.controls.settings.virtual_mouse_enabled {
                    return;
                }
                if self.pad_in_menu() {
                    self.client.mobile.controls.settings.virtual_mouse_hidden ^= true;
                    self.client.settings.touch.virtual_mouse_hidden =
                        self.client.mobile.controls.settings.virtual_mouse_hidden;
                    self.client.mobile.ui.menu_direct_pointer =
                        self.client.mobile.controls.settings.virtual_mouse_hidden;
                    self.client.settings.touch = self.client.mobile.controls.settings.clone();
                    let _ = self.client.mobile.controls.settings.save();
                } else {
                    self.client.mobile.ui.goy_in_game_mouse ^= true;
                    self.client.mobile.ui.menu_direct_pointer =
                        !self.client.mobile.ui.goy_in_game_mouse;
                }
                self.android_sync_pointer(lp);
                self.android_touch_haptic(14);
            }
            return;
        }
        let Some(key) = sunrise_client::keybinds::key_code(name) else {
            return;
        };
        if down {
            self.client.mobile.custom_keys.insert(key);
            self.client.physical_keys.insert(key);
        } else {
            self.client.mobile.custom_keys.remove(&key);
            self.client.physical_keys.remove(&key);
        }
        if down
            && sunrise_client::keybinds::key_name(key)
                == Some(self.client.settings.keys.get("key.fullscreen"))
        {
            self.toggle_fullscreen(lp);
            return;
        }
        if down && self.screenshot_shortcut(key, false) {
            return;
        }
        let action = if down {
            KeyAction::Press
        } else {
            KeyAction::Release
        };
        if self.debug_key(lp, key, action) {
            return;
        }
        if !down {
            self.touch_key_for_mods(key, false);
            if self.screen_key_released(key) {
                return;
            }
        } else if self.screen_key_pressed(key, false) {
            return;
        }
        self.native_panel_key_event(key, down, false);
        // Starling: and the mods made with the mod API (pocket/touch_mod_keys.rs).
        if down {
            self.touch_key_for_mods(key, true);
        }
        if self.client.screen == Screen::Options {
            if down {
                let _ = self.options_key(lp, key, None);
            }
            return;
        }
        // Raw Shift and Control are the touch Sneak and Sprint buttons:
        // set their toggle state directly so both Hold and Toggle modes work reliably,
        // and also update `self.client.keys` so inventory Shift-click works.
        if matches!(
            key,
            KeyCode::ShiftLeft | KeyCode::ShiftRight | KeyCode::ControlLeft | KeyCode::ControlRight
        ) {
            if down {
                self.client.keys.insert(key);
            } else {
                self.client.keys.remove(&key);
            }
            let slot = usize::from(matches!(key, KeyCode::ControlLeft | KeyCode::ControlRight));
            self.touch_set_toggle(slot, down);
            if slot == 1
                && !down
                && let Some(player) = lp.common.pl.player.as_mut()
            {
                player.sprinting = false;
            }
            for mapped in self.client.settings.keys.translate_all(key) {
                match mapped {
                    Ok(code)
                        if !matches!(
                            code,
                            KeyCode::ShiftLeft
                                | KeyCode::ShiftRight
                                | KeyCode::ControlLeft
                                | KeyCode::ControlRight
                        ) =>
                    {
                        let _ = self.mobile_mapped_key(lp, code, down, code);
                    }
                    Err(button) => {
                        let _ = self.android_custom_mouse(lp, button, down);
                    }
                    _ => {}
                }
            }
            return;
        }
        if self.pad_in_menu() && down {
            if key == KeyCode::Escape {
                let _ = self.pad_back();
                return;
            }
            if key == KeyCode::KeyE
                && matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            {
                let _ = self.pad_back();
                return;
            }
            if self.client.screen == Screen::Inventory
                && (self.merchant_key(lp, key) || self.recipe_book_key(lp, key))
            {
                return;
            }
            if self.client.screen == Screen::Chat && self.client.title.0.is_none() {
                self.client.keys.insert(key);
                self.chat_key_code(lp, key, None);
                return;
            }
            if self.client.title.0.is_some() {
                let (w, h) = self.gui_size();
                let shift = self.has_shift_down();
                if let Some(t) = self.client.title.0.as_mut() {
                    match key {
                        KeyCode::Escape => {
                            t.escape();
                            self.save_title_options();
                        }
                        KeyCode::F5 => t.refresh_servers(),
                        KeyCode::Tab => t.tab_dir(shift, (w, h)),
                        KeyCode::ArrowLeft
                        | KeyCode::ArrowRight
                        | KeyCode::ArrowUp
                        | KeyCode::ArrowDown => t.arrow_key(key, (w, h), false),
                        KeyCode::Backspace => self.title_edit(None, true),
                        _ => {}
                    }
                }
                return;
            }
        }
        // On an inventory the key goes where a keyboard's would, as an action button's does
        // (`control_key_down`): a number over a slot moves its stack there. Its mappings below
        // (`translate_all`) are the world's and never reached the screen: buttons bound to 1-9
        // did nothing over an inventory (#preview, mr.demon174, 30/11).
        if matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && self.client.title.0.is_none()
        {
            if down {
                let _ = self.control_key_down(key);
            } else {
                self.control_key_up(key);
            }
            return;
        }
        if !down && self.client.screen == Screen::Chat && self.client.title.0.is_none() {
            self.client.keys.remove(&key);
        }
        if self.client.screen == Screen::Playing
            && down
            && sunrise_client::keybinds::key_name(key)
                .is_some_and(|n| self.client.settings.keys.get("key.smoothCamera") == n)
        {
            self.client.smooth_camera = !self.client.smooth_camera;
        }
        let translated = self.client.settings.keys.translate_all(key);
        if translated.is_empty() {
            if down && matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
                let _ = self.key_pressed(lp, key, key);
            }
        } else {
            for mapped in translated {
                let result = match mapped {
                    Ok(code) => self.mobile_mapped_key(lp, code, down, code),
                    Err(button) => self.android_custom_mouse(lp, button, down),
                };
                if let Err(error) = result {
                    log::warn!("Custom touch key: {error}");
                }
            }
        }
        if !cfg!(target_os = "ios")
            && down
            && matches!(key, KeyCode::KeyT | KeyCode::Slash)
            && self.client.screen == Screen::Chat
        {
            self.android_show_keyboard();
        }
        // After handling, as the window's and the socket's: the mods' key mappings hear the key.
        // A native mod's (Sunrise zoom on C, Supercam on F4) never heard a touch button's (#1083).
        self.socket_key_input(lp, key, if down { "down" } else { "up" });
    }

    pub(super) fn android_touch_haptic(&self, millis: u32) {
        if self.client.mobile.controls.settings.ui_vibrate {
            mobile_platform::vibrate(sunrise_client::gamepad::Pulse {
                strong: 0.30,
                weak: 0.55,
                millis,
            });
        }
    }

    pub(super) fn android_set_virtual_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        enabled: bool,
    ) {
        if !enabled {
            self.client.mobile.ui.cancel_relative();
            for right in self.client.mobile.ui.release_all_mouse() {
                let button = if right {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                let _ = self.android_custom_mouse(lp, button, false);
            }
            self.client.mobile.ui.saved_virtual_cursor = Some(self.client.cursor);
            self.client.mobile.ui.virtual_mouse = false;
            return;
        }
        self.client.mobile.ui.virtual_mouse = true;
        if let Some(position) = self.client.mobile.ui.saved_virtual_cursor.take() {
            self.client.cursor = position;
        } else {
            self.client.mobile.ui.cursor_initialized = false;
        }
        self.client.mobile.ui.mouse_buttons_pos = self.client.mobile.controls.settings.mouse_buttons_pos;
        self.sync_mobile_viewport();
    }

    fn sync_mobile_viewport(&mut self) {
        #[cfg(target_os = "ios")]
        if let Some(r) = self.client.renderer.0.as_ref() {
            let size = [r.config.width, r.config.height];
            self.sync_interface_cursor(size);
        }
        #[cfg(not(target_os = "ios"))]
        if let Some(b) = self.gui_batch() {
            self.client
                .mobile
                .ui
                .sync_viewport_cursor(&mut self.client.cursor, [b.width, b.height]);
        }
    }

    /// Another launcher's layout the imports just made the GoyControl preset `preset` of: the
    /// controls take it as the presets window does, switching from MCPE's first.
    ///
    /// The file comes in whatever screen is up, Options among them (#1376): Options' copy of the
    /// touch settings follows, or closing Options put the copy it opened with (the protected
    /// Default) back over the imported preset and wrote it.
    pub(super) fn touch_layout_imported(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        preset: &std::path::Path,
    ) {
        use sunrise_client::android_controls::ControlStyle;
        let Some(id) = preset.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            return;
        };
        // Before the first frame's controls: their start copies Options' settings over them.
        self.mobile_init(lp);
        let home = std::path::Path::new(".");
        self.android_release_touch_keys(lp, true);
        self.client.mobile.controls.clear();
        if self.client.mobile.controls.settings.control_style != ControlStyle::GoyControl {
            self.client.mobile.ui.goy_in_game_mouse = false;
            self.client
                .mobile
                .controls
                .settings
                .switch_control_system(home, ControlStyle::GoyControl);
        }
        self.client
            .mobile
            .controls
            .settings
            .select_preset(home, ControlStyle::GoyControl, &id);
        self.client.mobile.ui.goy_mode = true;
        self.client
            .mobile
            .ui
            .refresh_presets_cache(ControlStyle::GoyControl);
        self.android_sync_pointer(lp);
        self.client.settings.touch = self.client.mobile.controls.settings.clone();
    }

    /// State-driven Virtual Mouse visibility synchronization across MCPE and GoyControl.
    pub(super) fn android_sync_pointer(&mut self) {
        self.client.mobile.ui.pointer_off = !self.client.mobile.controls.settings.virtual_mouse_enabled;
        let in_menu = self.pad_in_menu() || (cfg!(target_os = "ios") && self.catalog_open());
        if self.client.mobile.ui.virtual_mouse {
            self.sync_mobile_viewport();
        }
        let want = self.client.mobile.ui.compute_virtual_mouse_visibility(
            &self.client.mobile.controls,
            in_menu,
            self.client.chat_ui.hide_gui,
            self.touch_shown(),
            self.client.captured,
        );
        if self.client.mobile.ui.virtual_mouse != want {
            self.android_set_virtual_mouse(lp, want);
        }
    }

    /// A Scroll Wheel button over a screen (inventory, menu, list): one wheel step at the pointer,
    /// as the virtual mouse's second finger makes (`android_virtual_touch`).
    fn android_screen_wheel(&mut self, steps: f32) {
        if self.client.screen == Screen::Options {
            if let Err(error) = self.options_scroll(steps, true) {
                log::warn!("Scroll wheel button: {error}");
            }
            return;
        }
        let id = self.client.window.0.as_ref().map_or(WindowId::dummy(), |w| w.id());
        self.handle_window_event(
            &SyntheticLoop,
            id,
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(0.0, steps),
                phase: TouchPhase::Moved,
            },
            InputOrigin::User,
        );
    }

    /// A touch button that is a mouse button's: the mods' key mappings bound to that button hear
    /// it as they hear the mouse's (`mod_mappings_button`), as `touch_key_for_mods` does for a
    /// key's, then the game acts on it.
    fn android_custom_button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.mod_mappings_button(button, down);
        self.android_custom_mouse(button, down)
    }

    fn android_custom_mouse(&mut self, button: MouseButton, down: bool) -> Result<()> {
        if self.client.screen == Screen::Options && self.options_waiting_for_key() {
            if down {
                return self.options_bind_mouse(lp, button);
            }
            return Ok(());
        }
        if self.pad_in_menu() && !matches!(self.client.screen, Screen::Inventory | Screen::Creative)
        {
            let right = button == MouseButton::Right;
            if matches!(button, MouseButton::Left | MouseButton::Right) {
                let id = self
                    .client
                    .window
                    .0
                    .as_ref()
                    .map_or(WindowId::dummy(), |w| w.id());
                return self.android_menu_mouse(lp, &SyntheticLoop, id, right, down);
            }
            return Ok(());
        }
        if !matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
            if down && !self.client.captured && self.client.focused {
                self.capture(lp, true);
            }
            self.native_mouse_button_post(
                lp,
                match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(i) => i as i32,
                },
                down,
                0,
            );
            if down
                && self.client.settings.keys.get("key.smoothCamera")
                    == sunrise_client::keybinds::mouse_name(button)
            {
                self.client.smooth_camera = !self.client.smooth_camera;
            }
            // The mods' mappings hear the button, as the window's (Earshot's push to talk on
            // mouse 4 never heard a touch button's, #1083).
            self.mod_mappings_button(button, down);
            let mapped = self.client.settings.keys.translate_mouse_all(button);
            if mapped.is_empty() {
                return self.play_mouse(lp, button, down);
            }
            for item in mapped {
                match item {
                    Err(b) => self.play_mouse(lp, b, down)?,
                    Ok(k) => self.mobile_mapped_key(lp, k, down, k)?,
                }
            }
            return Ok(());
        }
        if let Some(key) = self
            .client
            .settings
            .keys
            .container_mouse_key(button, lp.common.pl.creative)
        {
            if down && lp.common.pl.carried.is_none() {
                self.inventory_hotkey(lp, key);
            }
            return Ok(());
        }
        let right = button == MouseButton::Right;
        if !matches!(button, MouseButton::Left | MouseButton::Right) {
            if self.client.settings.keys.get("key.pickItem")
                == sunrise_client::keybinds::mouse_name(button)
            {
                if down {
                    self.inventory_pick_press(lp);
                } else {
                    self.inventory_pick_release(lp);
                }
            }
            return Ok(());
        }
        // Held as the window's press is (`physical_buttons`, `drag_button`): while a touch button
        // holds it, the pointer's moves drag the quick craft over the slots, as a mouse does.
        // GoyControl's PRI held while the touchpad moved spread nothing (#preview, Poarthy, 02/12).
        if down {
            self.client.physical_buttons.insert(button);
            self.client.drag_button = Some(button);
        }
        if down {
            if self.client.screen == Screen::Creative {
                self.click_creative(lp, right);
            } else {
                self.inventory_press(lp, right);
            }
        } else {
            self.inventory_mouse_release(lp, right);
            if self.client.screen == Screen::Creative && !right {
                self.client.creative_screen.0.release();
            }
            self.station_release(lp);
            self.recipe_book_release();
            self.loom_release(lp);
        }
        Ok(())
    }

    fn android_menu_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
        right: bool,
        down: bool,
    ) -> Result<()> {
        let button = if right {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        if matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
            self.android_custom_mouse(lp, button, down)
        } else {
            let id = if id == WindowId::dummy() {
                self.client
                    .window
                    .0
                    .as_ref()
                    .map_or(WindowId::dummy(), |w| w.id())
            } else {
                id
            };
            self.menu_synthetic_event(
                lp,
                events,
                id,
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    button,
                    state: if down {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                },
                None,
            );
            // A screen drags only under the button the window pressed (`drag_button`) or the
            // pad holds; this press is the pad's kind, so the touchpad's moves while it is
            // held (GoyControl's PRI on a scrollbar or a slider) would drag nothing.
            self.client.drag_button = down.then_some(button);
            if !right && !down {
                self.touch_field_click();
                if self.on_text_field(lp) == Some(true) {
                    self.android_show_keyboard(lp);
                }
            }
            Ok(())
        }
    }
    pub(super) fn android_aux_touch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        t: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) -> Result<bool> {
        self.client.mobile.ui.goy_mode = self.client.mobile.controls.settings.control_style
            == sunrise_client::android_controls::ControlStyle::GoyControl;
        if t.phase == TouchPhase::Ended
            && let Some((right, last)) = self.client.mobile.ui.release_mouse(t.id)
        {
            self.client.mobile.controls.consume_ignored(t.id, true);
            if last {
                self.android_menu_mouse(lp, events, id, right, false)?;
            }
            return Ok(true);
        }
        if t.phase == TouchPhase::Cancelled {
            // Starling: LMB and RMB moved by a finger the system then took away (a swipe
            // from the screen's edge) stay where they were left, the next start too.
            let moving = self.client.mobile.ui.mouse_grip.is_some();
            self.client.mobile.ui.cancel();
            self.android_release_touch_keys(true);
            if moving {
                let _ = self.client.mobile.controls.settings.save();
            }
            return Ok(true);
        }
        if t.phase == TouchPhase::Ended && self.client.mobile.ui.owns_key(t.id) {
            self.client.mobile.controls.consume_ignored(t.id, true);
            if let Some(key) = self.client.mobile.ui.key_up(t.id) {
                self.android_key_up(lp, key);
            }
            return Ok(true);
        }
        let size = if let Some(r) = self.client.renderer.0.as_ref() {
            winit::dpi::PhysicalSize::new(r.config.width, r.config.height)
        } else if let Some(window) = self.client.window.0.as_ref() {
            window.inner_size()
        } else {
            return Ok(false);
        };
        let mut b = HudBatch::new(
            [size.width, size.height],
            self.client.settings.gui_scale_inputs(),
        );
        let insets = self.button_safe_insets(&b);
        let area = hud_room::HudArea::begin(&mut b, insets);
        note_hub_layout(
            "hit",
            b.scale,
            insets,
            b.width,
            self.client.mobile.ui.utility_offset_y,
        );
        let p = area.local_point([t.location.x as f32, t.location.y as f32], b.scale);
        // The grip over the virtual mouse's LMB and RMB: the pair follows a finger that has
        // rested on it (`Action::MouseGrip`), and where it is let go is kept.
        self.client.mobile.ui.mouse_buttons_pos = self.client.mobile.controls.settings.mouse_buttons_pos;
        let ended = t.phase == TouchPhase::Ended;
        let grip = self.client.mobile
            .ui
            .mouse_grip_move(t.id, p, [b.width, b.height], ended);
        if let Some(pos) = grip {
            let moved = self.client.mobile.controls.settings.mouse_buttons_pos != pos;
            self.client.mobile.controls.settings.mouse_buttons_pos = pos;
            if ended {
                self.client.mobile.controls.consume_ignored(t.id, true);
            }
            if moved || ended {
                self.client.settings.touch.mouse_buttons_pos = pos;
            }
            if ended {
                let _ = self.client.mobile.controls.settings.save();
            }
            return Ok(true);
        }
        let hub_before = self.client.mobile.ui.hub_state();
        if !self.client.mobile.ui.owns_relative(t.id)
            && !self.client.mobile.ui.owns_gesture(t.id)
            && let Some(menu_act) = self.client.mobile.ui.floating_menu_touch(
                &mut b,
                &self.client.gui.atlas,
                t.id,
                t.phase,
                p,
                &mut self.client.mobile.controls.settings,
            )
        {
            use sunrise_client::android_control_ui::InGameMenuAction;
            self.client.mobile.controls.clear();
            self.client.mobile.controls.ignore(t.id);
            // The hub answers a finger on an empty part of it with `Close` too, to keep it from the
            // game: only a tap that did something (an action, or a page, tab or dialog changed)
            // clicks and buzzes.
            let did = !matches!(menu_act, InGameMenuAction::Close)
                || self.client.mobile.ui.hub_state() != hub_before;
            if t.phase == TouchPhase::Started && did {
                self.client.audio.0.play_button_click();
                self.android_touch_haptic(12);
            }
            match menu_act {
                InGameMenuAction::Close => {}
                InGameMenuAction::OpenControlEditor => {
                    self.client.mobile.controls.open_editor();
                    self.android_sync_pointer(lp);
                }
                InGameMenuAction::SetControlStyle(style) => {
                    self.android_release_touch_keys(lp, true);
                    self.client.mobile.ui.goy_in_game_mouse = false;
                    self.client.mobile.controls.clear();
                    self.client
                        .mobile
                        .controls
                        .settings
                        .switch_control_system(std::path::Path::new("."), style);
                    self.client.mobile.ui.goy_mode =
                        style == sunrise_client::android_controls::ControlStyle::GoyControl;
                    self.client.mobile.ui.refresh_presets_cache(style);
                    self.android_sync_pointer(lp);
                }
                InGameMenuAction::SelectPreset(preset_id) => {
                    let cur_style = self.client.mobile.controls.settings.control_style;
                    self.client.mobile.controls.settings.select_preset(
                        std::path::Path::new("."),
                        cur_style,
                        &preset_id,
                    );
                    self.client.mobile.ui.refresh_presets_cache(cur_style);
                }
                // The file comes through the inbox (`touch_layout_imported`).
                InGameMenuAction::ImportPreset => {
                    if !sunrise_client::platform::pick_file() {
                        self.client
                            .imports
                            .say_failed("No file picker opened".into());
                    }
                }
                InGameMenuAction::DeletePreset(preset_id) => {
                    let cur_style = self.client.mobile.controls.settings.control_style;
                    if let Err(e) = self.client.mobile.controls.settings.delete_preset(
                        std::path::Path::new("."),
                        cur_style,
                        &preset_id,
                    ) {
                        log::warn!("Sunrise: control preset {preset_id} was not deleted: {e}");
                    }
                    self.client.mobile.ui.refresh_presets_cache(cur_style);
                }
                InGameMenuAction::CopyPreset {
                    source_id,
                    name,
                    description,
                } => {
                    let cur_style = self.client.mobile.controls.settings.control_style;
                    if let Ok(meta) = sunrise_client::android_controls::Settings::copy_preset(
                        std::path::Path::new("."),
                        cur_style,
                        &source_id,
                        &name,
                        &description,
                    ) {
                        self.client.mobile.controls.settings.select_preset(
                            std::path::Path::new("."),
                            cur_style,
                            &meta.id,
                        );
                        self.client.mobile.ui.refresh_presets_cache(cur_style);
                    }
                }
                InGameMenuAction::UpdatePresetMeta {
                    id: preset_id,
                    name,
                    description,
                } => {
                    let cur_style = self.client.mobile.controls.settings.control_style;
                    let _ = self.client.mobile.controls.settings.update_preset_meta(
                        std::path::Path::new("."),
                        cur_style,
                        &preset_id,
                        &name,
                        &description,
                    );
                    self.client.mobile.ui.refresh_presets_cache(cur_style);
                }
                InGameMenuAction::ApplyPreset(name) => {
                    self.client.mobile.controls.settings.apply_preset(name);
                    self.client.mobile.controls.sync_drawer();
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::LoadSavedProfile(idx) => {
                    let saved = sunrise_client::android_controls::Settings::list_profiles(
                        std::path::Path::new("."),
                    );
                    if let Some(name) = saved.get(idx) {
                        self.client.mobile.controls.settings =
                            sunrise_client::android_controls::Settings::load_profile(
                                std::path::Path::new("."),
                                name,
                            );
                        self.client.mobile.controls.sync_drawer();
                    }
                }
                InGameMenuAction::PresetVisibilityAll => {
                    self.client.mobile.controls.settings.apply_visibility_preset_all();
                    self.client.mobile.controls.sync_drawer();
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::CycleMovementMode => {
                    use sunrise_client::android_controls::Mode;
                    self.client.mobile.controls.settings.mode =
                        match self.client.mobile.controls.settings.mode {
                            Mode::Dpad => Mode::Crosshair,
                            Mode::Crosshair => Mode::Tap,
                            Mode::Tap => Mode::Dpad,
                        };
                    if self.client.mobile.controls.settings.mode != Mode::Crosshair {
                        self.client.mobile.controls.settings.split_controls = false;
                    }
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::CycleJoystickArea => {
                    self.client
                        .mobile
                        .controls
                        .settings
                        .joystick_style
                        .move_area = self
                        .client
                        .mobile
                        .controls
                        .settings
                        .joystick_style
                        .move_area
                        .next();
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::ToggleAnalogMovement => {
                    self.client.mobile.controls.settings.analog_movement ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleInteractionLook => {
                    self.client.mobile.controls.settings.attack_button_look ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleSplitTouch => {
                    self.client.mobile.controls.settings.toggle_split_touch();
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::ToggleInvertY => {
                    let next = !self.client.mobile.controls.settings.invert_y;
                    self.client.mobile.controls.settings.invert_y = next;
                    self.client.settings.invert_y = next;
                    let _ = self.client.mobile.controls.settings.save();
                    self.client.settings.save(&Self::options_path());
                }
                InGameMenuAction::ToggleLeftHanded => {
                    self.client.mobile.controls.settings.left_handed =
                        !self.client.mobile.controls.settings.left_handed;
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::ToggleSprintMode => {
                    let next = !self.client.mobile.controls.settings.sprint_toggle;
                    self.client.mobile.controls.settings.sprint_toggle = next;
                    self.client.mobile.controls.settings.toggle_sprint = next;
                    self.client.settings.toggle_sprint = next;
                    let _ = self.client.mobile.controls.settings.save();
                    self.client.settings.save(&Self::options_path());
                }
                InGameMenuAction::ToggleInventoryControls => {
                    self.client.mobile.controls.settings.inventory_controls =
                        !self.client.mobile.controls.settings.inventory_controls;
                    let _ = self.client.mobile.controls.settings.save();
                    self.android_sync_pointer(lp);
                }
                InGameMenuAction::ToggleVibrate | InGameMenuAction::ToggleUiVibrate => {
                    let ui = matches!(menu_act, InGameMenuAction::ToggleUiVibrate);
                    let value = if ui {
                        &mut self.client.mobile.controls.settings.ui_vibrate
                    } else {
                        &mut self.client.mobile.controls.settings.vibrate
                    };
                    *value = !*value;
                    let next = *value;
                    let _ = self.client.mobile.controls.settings.save();
                    if next && ui {
                        self.android_touch_haptic(22);
                    } else {
                        mobile_platform::cancel_vibration();
                    }
                }
                InGameMenuAction::ToggleAutoJump => {
                    let next = !self.client.mobile.controls.settings.auto_jump;
                    self.client.mobile.controls.settings.auto_jump = next;
                    self.client.settings.auto_jump = next;
                    if let Some(player) = lp.common.pl.player.as_mut() {
                        player.auto_jump_enabled = next;
                    }
                    let _ = self.client.mobile.controls.settings.save();
                    self.client.settings.save(&Self::options_path());
                }
                InGameMenuAction::ToggleKeyboardButton => {
                    self.client.mobile.controls.settings.keyboard_button ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleOffhandButton => {
                    self.client.mobile.controls.settings.offhand_button ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleShieldButton => {
                    self.client.mobile.controls.settings.shield_button ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleHotbarMagnifier => {
                    self.client.mobile.controls.settings.hotbar_magnifier ^= true;
                    self.client.mobile.controls.settings.save()?;
                }
                InGameMenuAction::ToggleGyro => {
                    self.client.mobile.controls.settings.gyroscope =
                        !self.client.mobile.controls.settings.gyroscope;
                    let _ = self.client.mobile.controls.settings.save();
                }
                #[cfg(target_os = "ios")]
                InGameMenuAction::HubQuick(i) => self.hub_shortcut(i),
                InGameMenuAction::ToggleVirtualMouse => {
                    let next = !self.client.mobile.controls.settings.virtual_mouse_enabled;
                    self.client.mobile.controls.settings.virtual_mouse_enabled = next;
                    self.client.mobile.ui.pointer_off = !next;
                    self.client.mobile.ui.menu_direct_pointer = true;
                    self.client.mobile.controls.settings.virtual_mouse_hidden = true;
                    self.client.mobile.ui.goy_in_game_mouse = false;
                    let _ = self.client.mobile.controls.settings.save();
                    self.android_sync_pointer(lp);
                }
                InGameMenuAction::SetVirtualMouseSpeed(spd) => {
                    self.client
                        .mobile
                        .controls
                        .settings
                        .virtual_mouse_sensitivity = spd.clamp(0.25, 3.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::StepVirtualMouseSpeed(dir) => {
                    self.client
                        .mobile
                        .controls
                        .settings
                        .virtual_mouse_sensitivity = (self
                        .client
                        .mobile
                        .controls
                        .settings
                        .virtual_mouse_sensitivity
                        + dir as f32 * 0.25)
                        .clamp(0.25, 3.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::SetVirtualMousePointerSize(scale) => {
                    self.client
                        .mobile
                        .controls
                        .settings
                        .virtual_mouse_pointer_scale = scale.clamp(0.5, 2.0);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::SetGyroSensitivity(val) => {
                    self.client.mobile.controls.settings.gyro_sensitivity = val.clamp(0.10, 3.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::StepGyroSensitivity(dir) => {
                    self.client.mobile.controls.settings.gyro_sensitivity =
                        (self.client.mobile.controls.settings.gyro_sensitivity + dir as f32 * 0.20)
                            .clamp(0.20, 3.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::SetTouchSensitivity(sens) => {
                    self.client.mobile.controls.settings.sensitivity = sens.clamp(0.10, 3.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::StepTouchSensitivity(dir) => {
                    self.client.mobile.controls.settings.sensitivity =
                        (self.client.mobile.controls.settings.sensitivity + dir as f32 * 0.15)
                            .clamp(0.10, 3.0);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::ToggleHudMenus => {
                    self.client.mobile.controls.settings.toggle_all_menus();
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::CycleHudOpacity => {
                    let settings = &mut self.client.mobile.controls.settings;
                    let current = settings.layouts[0][0].opacity;
                    let next = [0.2, 0.4, 0.6, 0.8, 1.0]
                        .into_iter()
                        .find(|v| *v > current + 0.001)
                        .unwrap_or(0.2);
                    for p in settings.layouts.iter_mut().flatten().chain(
                        settings
                            .custom_buttons
                            .iter_mut()
                            .flat_map(|b| &mut b.layouts),
                    ) {
                        p.opacity = next;
                    }
                    let _ = settings.save();
                }
                InGameMenuAction::SetButtonScale(val) => {
                    self.client.mobile.controls.settings.button_scale = val.clamp(0.50, 2.00);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::SetHotbarSize(mm) => {
                    let [least, most] = sunrise_client::android_controls::pocket::SLOT_MM_RANGE;
                    let settings = &mut self.client.mobile.controls.settings;
                    settings.hotbar_mm = mm.clamp(least, most);
                    // The size is the bigger hotbar's: asking for one turns it on.
                    settings.big_hotbar = true;
                    let _ = settings.save();
                }
                InGameMenuAction::ResetSizes => {
                    let factory = sunrise_client::android_controls::Settings::default();
                    let settings = &mut self.client.mobile.controls.settings;
                    settings.button_scale = factory.button_scale;
                    settings.hotbar_mm = factory.hotbar_mm;
                    settings.big_hotbar = factory.big_hotbar;
                    let _ = settings.save();
                }
                InGameMenuAction::StepButtonScale(dir) => {
                    self.client.mobile.controls.settings.button_scale =
                        (self.client.mobile.controls.settings.button_scale + dir as f32 * 0.10)
                            .clamp(0.5, 2.0);
                    let _ = self.client.mobile.controls.settings.save();
                }
                InGameMenuAction::TriggerKey(key) => {
                    if !self.debug_key(lp, key, KeyAction::Press) {
                        self.key_pressed(lp, key, key)?;
                    }
                    self.debug_key(key, KeyAction::Release);
                    if !cfg!(target_os = "ios")
                        && matches!(key, KeyCode::KeyT | KeyCode::Slash)
                        && self.client.screen == Screen::Chat
                    {
                        self.android_show_keyboard(lp);
                    }
                }
                InGameMenuAction::OpenKeyboard => {
                    self.android_show_keyboard(lp);
                }
                InGameMenuAction::ForceKill => {
                    let _ = self.client.mobile.controls.settings.save();
                    std::process::exit(0);
                }
                // As the pause menu's Launcher row: a world saves and the game ends as Quit does,
                // and the app starts again in the launcher (ha_launcher).
                InGameMenuAction::OpenLauncher => {
                    #[cfg(target_os = "android")]
                    crate::ha_launcher::back_to_launcher();
                    if self.client.title.is_some() || lp.common.pl.player.as_ref().is_none() {
                        #[cfg(target_os = "ios")]
                        crate::ha_launcher::back_to_launcher();
                        events.exit();
                    } else {
                        self.begin_closing_save(!cfg!(target_os = "ios"))?;
                        #[cfg(target_os = "ios")]
                        crate::ha_launcher::SAVE_TO_LAUNCHER
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                }
                InGameMenuAction::OpenLogs => {
                    // Logs are private to the app; the SAF provider shares the Reports
                    // folder the diagnostics exporter writes into.
                    if !mobile_platform::open_documents("reports") {
                        self.client_system_message(lp, sunrise_client::text::Text::literal(
                            "Could not open Reports. Logs are in the game folder's logs/ directory.",
                        ));
                    }
                }
                InGameMenuAction::EditPresetField(description) => {
                    if let Some(dlg) = self.client.mobile.ui.preset_dialog.as_mut() {
                        dlg.editing_desc = description;
                        mobile_platform::show(if description {
                            &dlg.desc_input
                        } else {
                            &dlg.name_input
                        });
                    }
                }
                InGameMenuAction::SetResolutionScale(pct) => {
                    let clamped = pct.clamp(25, 100);
                    let changed = self
                        .client
                        .mobile
                        .controls
                        .settings
                        .resolution_scale_percent
                        != clamped
                        || self.client.settings.sunrise.resolution_scale != clamped;
                    self.client
                        .mobile
                        .controls
                        .settings
                        .resolution_scale_percent = clamped;
                    self.client.settings.sunrise.resolution_scale = clamped;
                    if let Some(r) = self.client.renderer.0.as_mut() {
                        r.set_world_post(
                            clamped as f32 / 100.0,
                            self.client.settings.sunrise.fxaa,
                            self.client.settings.sunrise.taa,
                            self.client.settings.sunrise.upscaling.ratio(),
                            self.client.settings.sunrise.upscaling_sharpness as f32 / 100.0,
                        );
                    }
                    if changed {
                        let _ = self.client.mobile.controls.settings.save();
                        self.client.settings.save(&Self::options_path());
                    }
                }
                InGameMenuAction::ToggleGameAnimations => {
                    let next = !self.client.mobile.controls.settings.disable_game_animations;
                    self.client.mobile.controls.settings.disable_game_animations = next;
                    sunrise_client::android_control_theme::motion::set_game_animations_disabled(
                        next,
                    );
                    let _ = self.client.mobile.controls.settings.save();
                    if let Some(r) = self.client.renderer.0.as_mut() {
                        r.animated_textures =
                            self.client.settings.sunrise.animated_textures && !next;
                    }
                }
                InGameMenuAction::TogglePauseInBackground => {
                    // Vanilla's pauseOnLostFocus (F3+P), which `pause_if_inactive` and the sound
                    // leaving with the focus (`save_when_focus_leaves`) both read.
                    let next = !self.client.settings.file.bool("pauseOnLostFocus");
                    self.client.settings.file.set(
                        "pauseOnLostFocus",
                        sunrise_client::options_file::V::Bool(next),
                    );
                    self.client.settings.save(&Self::options_path());
                    self.client.mobile.ui.pause_in_background = next;
                }
                InGameMenuAction::SendCustomInput(token) => {
                    self.android_sync_pointer(lp);
                    self.android_custom_token_tap(lp, &token);
                }
            }
            // Hub actions edit the live controls while Options edits its copy.
            // Keep that copy current before another option change applies it.
            self.client.settings.touch = self.client.mobile.controls.settings.clone();
            return Ok(true);
        }
        if t.phase == TouchPhase::Moved {
            return Ok(false);
        }
        // The button layout and pointer share the hub's safe-area coordinates.
        if t.phase == TouchPhase::Started
            && !self.client.mobile.ui.owns_relative(t.id)
            && !self.client.mobile.ui.owns_gesture(t.id)
            && let Some(action) =
                self.client
                    .mobile
                    .ui
                    .action(b.width, b.height, p, self.pad_in_menu())
        {
            {
                // LMB and RMB press like a mouse's buttons: Shift latched over an inventory (a
                // quick move) and walking stay as they are.
                if !matches!(action, Action::MouseButton(_) | Action::MouseGrip) {
                    self.client.mobile.controls.clear();
                }
                self.client.mobile.controls.ignore(t.id);
                match action {
                    Action::LatchF3 => {
                        let was = self.client.mobile.ui.key_held(KeyCode::F3);
                        self.client.mobile.ui.f3_latched = !self.client.mobile.ui.f3_latched;
                        let now = self.client.mobile.ui.key_held(KeyCode::F3);
                        if !was && now {
                            self.client.physical_keys.insert(KeyCode::F3);
                            self.debug_key(lp, KeyCode::F3, KeyAction::Press);
                        }
                        if was && !now {
                            self.android_key_up(lp, KeyCode::F3);
                        }
                    }
                    Action::Pick => {
                        self.play_mouse(lp, MouseButton::Middle, true)?;
                        self.play_mouse(lp, MouseButton::Middle, false)?;
                    }
                    Action::DebugCombo(key) => {
                        let held = self.client.mobile.ui.key_held(KeyCode::F3);
                        if !held {
                            self.debug_key(lp, KeyCode::F3, KeyAction::Press);
                        }
                        self.debug_key(lp, key, KeyAction::Press);
                        self.debug_key(lp, key, KeyAction::Release);
                        if !held {
                            self.debug_key(lp, KeyCode::F3, KeyAction::Release);
                        }
                    }
                    Action::MouseButton(right) => {
                        if self.client.mobile.ui.press_mouse(t.id, right) {
                            self.android_menu_mouse(lp, events, id, right, true)?;
                        }
                    }
                    Action::MouseGrip => {
                        self.client.mobile.ui.mouse_grip_start(t.id, p);
                    }
                    Action::VirtualMouse => {
                        if matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
                            // Cancel a prior drag without clicking/dropping at
                            // the toggle button, which is outside the inventory.
                            self.client.inv_clicks = Default::default();
                            self.client.inv_drag = None;
                            self.client.creative_screen.0.release();
                            self.loom_release(lp);
                        }
                        for right in self.client.mobile.ui.release_all_mouse() {
                            self.android_menu_mouse(lp, events, id, right, false)?;
                        }
                        self.client.mobile.ui.cancel();
                        self.client.mobile.ui.menu_direct_pointer =
                            !self.client.mobile.ui.menu_direct_pointer;
                        self.client.mobile.controls.settings.virtual_mouse_hidden =
                            self.client.mobile.ui.menu_direct_pointer;
                        self.client.settings.touch = self.client.mobile.controls.settings.clone();
                        self.client.mobile.controls.settings.save()?;
                        self.android_sync_pointer(lp);
                    }
                    Action::More => {
                        self.client.mobile.ui.expanded = !self.client.mobile.ui.expanded
                    }
                    Action::Keyboard => {
                        if mobile_platform::active() {
                            mobile_platform::hide();
                        } else {
                            self.android_show_keyboard(lp);
                        }
                    }
                    Action::Key(key) => {
                        if key == KeyCode::Escape {
                            mobile_platform::hide();
                            self.pad_back()?;
                        } else if matches!(
                            key,
                            KeyCode::Tab | KeyCode::ShiftLeft | KeyCode::ControlLeft
                        ) {
                            let down = if key == KeyCode::Tab {
                                if self.client.physical_keys.remove(&key) {
                                    false
                                } else {
                                    self.client.physical_keys.insert(key);
                                    true
                                }
                            } else {
                                self.client.mobile.ui.toggle_modifier(key)
                            };
                            if !self.pad_in_menu() {
                                self.mobile_mapped_key(lp, key, down, key)?;
                            }
                        } else {
                            if !self.client.mobile.ui.key_down(t.id, key) {
                                return Ok(true);
                            }
                            self.client.physical_keys.insert(key);
                            if !self.debug_key(lp, key, KeyAction::Press) {
                                self.key_pressed(lp, key, key)?;
                            }
                            if !cfg!(target_os = "ios")
                                && matches!(key, KeyCode::KeyT | KeyCode::Slash)
                                && self.client.screen == Screen::Chat
                            {
                                self.android_show_keyboard(lp);
                            }
                        }
                    }
                }
            }
            return Ok(true);
        }
        let _ = (events, id);
        Ok(false)
    }

    /// Text from the Android keyboard while a preset naming field has focus.
    /// Both naming dialogs (the editor's save-as and the hub's copy) type here
    /// instead of showing a keyboard inside the dialog.
    fn android_preset_typing(&mut self, out: &Output) -> bool {
        if self.android_label_typing(out) {
            if sunrise_client::android_control_ui::output_dismisses(out) {
                mobile_platform::hide();
            }
            return true;
        }
        let handled = sunrise_client::android_control_ui::apply_editor_or_preset_output(
            self.client.mobile.controls.editor.as_mut(),
            self.client.mobile.ui.preset_dialog.as_mut(),
            out,
        );
        if handled && sunrise_client::android_control_ui::output_dismisses(out) {
            mobile_platform::hide();
        }
        handled
    }

    pub(super) fn android_key_up(&mut self, lp: &mut crate::game::ClientTurn, key: KeyCode) {
        if self.client.mobile.custom_keys.contains(&key) {
            return;
        }
        self.client.physical_keys.remove(&key);
        self.client.keys.remove(&key);
        self.debug_key(lp, key, KeyAction::Release);
    }
    pub(super) fn android_release_touch_keys(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        cancelled: bool,
    ) {
        self.client.mobile.ui.clear_modifiers();
        if cancelled && matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
            self.client.inv_clicks = Default::default();
            self.client.inv_drag = None;
            self.client.creative_screen.0.release();
            self.loom_release(lp);
        }
        self.client.mobile.ui.cancel_relative();
        for right in self.client.mobile.ui.release_all_mouse() {
            let button = if right {
                MouseButton::Right
            } else {
                MouseButton::Left
            };
            if let Err(error) = self.android_custom_mouse(lp, button, false) {
                log::warn!("Release virtual mouse: {error}");
            }
        }

        if cancelled {
            self.client.mobile.hardware_keys.clear();
            mobile_platform::cancel_vibration();
            self.client.mobile.controls.clear();
            self.client.mobile.touch_aim = None;
        }
        self.android_custom_events(lp);
        for key in self.client.mobile.ui.release_keys() {
            if cancelled && key == KeyCode::F3 {
                self.client.physical_keys.remove(&key);
                self.client.debug_keys.modifier_down = false;
                self.client.debug_keys.used_debug_key_as_modifier = false;
                if self.client.screen == Screen::GameModeSwitcher {
                    self.close_gamemode_switcher(lp, false);
                }
            } else {
                self.android_key_up(lp, key);
            }
        }
    }
    fn android_menu_touch_release(&mut self, phase: TouchPhase) {
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.common.ui.options.release_touch_focus();
            if !self.client.mobile.ui.virtual_mouse {
                self.client.cursor = (-1., -1.);
            }
        }
    }
    pub(super) fn android_menu_touch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        t: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) {
        self.android_sync_pointer(lp);
        let point = [t.location.x as f32, t.location.y as f32];
        if self.touch_menu_owns(t.id)
            || (self.client.screen == Screen::Options
                && (!self.client.mobile.ui.virtual_mouse
                    || t.phase == TouchPhase::Started && self.on_wardrobe_preview(point)))
        {
            let [w, h] = self.touch_size();
            let slop = sunrise_client::touch::slop(w as f32, h as f32);
            self.touch_menu_pointer(events, id, t, point, slop);
            // This branch returns before `gesture()` sees the Ended: release the state a
            // Started may have left there, or it outlives the finger (see release_gesture).
            if matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.client.mobile.ui.release_gesture(t.id);
            }
            self.android_menu_touch_release(t.phase);
            return;
        }
        if self.client.mobile.ui.virtual_mouse {
            if matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.client.mobile.ui.release_gesture(t.id);
            }
            self.android_virtual_touch(t, events, id);
            return;
        }
        let Some(b) = self.gui_batch() else {
            // Starling: a silent return here drops the tap with no click and no action.
            log::warn!(
                "Sunrise: menu touch {:?} at ({:.0},{:.0}) dropped: no gui batch",
                t.phase,
                t.location.x,
                t.location.y
            );
            return;
        };
        let (x, y) = self.interface_point([t.location.x as f32, t.location.y as f32], b.scale);
        let p = [x, y];
        let track = self.on_scrollbar([t.location.x as f32, t.location.y as f32]);
        // A list of sliders scrolls under a thumb: a slider takes the finger only moving clearly
        // sideways (`TouchPointer::prefer_slider`'s rule).
        // Every screen's: a finger that starts dragging scrolls, and changes nothing unless it goes
        // clearly sideways on a slider.
        self.client.mobile.ui.defer_sliders = true;
        self.client.mobile.ui.slider_slop = 12.0 / b.scale;
        let direct = self
            .client
            .mobile
            .ui
            .direct_pointer(t.id, p, t.phase, track);
        if let Some(start) = self.client.mobile.ui.take_slider_press() {
            self.handle_window_event(
                lp,
                events,
                id,
                WindowEvent::CursorMoved {
                    device_id: t.device_id,
                    position: self.interface_window_point((start[0], start[1]), b.scale),
                },
                InputOrigin::User,
            );
            self.handle_window_event(
                lp,
                events,
                id,
                WindowEvent::MouseInput {
                    device_id: t.device_id,
                    button: MouseButton::Left,
                    state: ElementState::Pressed,
                },
                InputOrigin::User,
            );
        }
        self.handle_window_event(
            lp,
            events,
            id,
            WindowEvent::CursorMoved {
                device_id: t.device_id,
                position: t.location,
            },
            InputOrigin::User,
        );
        if direct {
            if t.phase != TouchPhase::Moved {
                self.handle_window_event(
                    lp,
                    events,
                    id,
                    WindowEvent::MouseInput {
                        device_id: t.device_id,
                        button: MouseButton::Left,
                        state: if t.phase == TouchPhase::Started {
                            ElementState::Pressed
                        } else {
                            ElementState::Released
                        },
                    },
                    InputOrigin::User,
                );
            }
            self.keyboard_after_tap(t, [t.location.x as f32, t.location.y as f32]);
            // As the branches above: this return skips `gesture()`'s Ended.
            if matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.client.mobile.ui.release_gesture(t.id);
            }
            self.android_menu_touch_release(t.phase);
            return;
        }
        let gesture = self.client.mobile.ui.gesture(
            t.id,
            [t.location.x as f32, t.location.y as f32],
            t.phase,
        );
        // Gesture deltas are physical pixels / 30; lists scroll 18 GUI pixels
        // per wheel step. Convert once, independent of display GUI scale.
        let gesture = match gesture {
            Gesture::Scroll(y) => Gesture::Scroll(y * 30. / (b.scale * 18.)),
            other => other,
        };
        match gesture {
            Gesture::Tap => {
                // Starling: the tap became a click pair here; say so, with the phase that
                // decided it (a tap turned into a scroll logs nothing today).
                if t.phase == TouchPhase::Ended {
                    log::info!(
                        "Sunrise: menu tap at ({:.0},{:.0}) -> click pair",
                        t.location.x,
                        t.location.y
                    );
                }
                let field = mobile_platform::field_at(p);
                for state in [ElementState::Pressed, ElementState::Released] {
                    self.handle_window_event(
                        lp,
                        events,
                        id,
                        WindowEvent::MouseInput {
                            device_id: t.device_id,
                            button: MouseButton::Left,
                            state,
                        },
                        InputOrigin::User,
                    );
                }
                // A tap that opened a screen did not tap its focused box (Create New World's name).
                let opened = self.keyboard_after_tap(t, [t.location.x as f32, t.location.y as f32]);
                if (field && !opened) || (!cfg!(target_os = "ios") && self.client.sign_edit.is_some()) {
                    self.android_show_keyboard();
                }
            }
            Gesture::Scroll(y) if self.client.screen == Screen::Options => {
                self.common.ui
                    .options
                    .scroll_at(&self.client.settings, (b.width, b.height), (p[0], p[1]), y);
            }
            Gesture::Scroll(y) => self.handle_window_event(
                lp,
                events,
                id,
                WindowEvent::MouseWheel {
                    device_id: t.device_id,
                    delta: MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(
                        0.,
                        f64::from(y) * 30. / self.client.settings.mouse_wheel_sensitivity.max(0.01),
                    )),
                    phase: TouchPhase::Moved,
                },
                InputOrigin::User,
            ),
            Gesture::None => {}
        }
        self.android_menu_touch_release(t.phase);
    }
    pub(super) fn android_virtual_touch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        t: &Touch,
        events: &dyn super::event_loop::EventLoopCtl,
        id: WindowId,
    ) {
        let Some(b) = self.gui_batch() else {
            return;
        };
        // Starling: a second finger beside the pointer's scrolls what the pointer is on (two
        // fingers moved together, as on a trackpad); the virtual mouse had no way to scroll.
        // Its steps are the direct touch's: 18 GUI pixels a wheel step.
        let at = [t.location.x as f32 / b.scale, t.location.y as f32 / b.scale];
        if let Some(moved) = self.client.mobile.ui.relative_scroll(t.id, at, t.phase) {
            #[cfg(target_os = "ios")]
            horizon_gamecontroller::pocket::track(0, 1.0);
            let gain = self.client.mobile
                .controls
                .settings
                .two_finger_scroll
                .clamp(0.5, 12.0);
            let steps = moved * gain / 18.0;
            if steps == 0.0 {
                return;
            }
            if self.client.screen == Screen::Options && !self.catalog_open() {
                let size = (b.width, b.height);
                self.common.ui
                    .options
                    .scroll_at(&self.client.settings, size, self.client.cursor, steps);
                return;
            }
            let sensitivity = self.client.settings.mouse_wheel_sensitivity.max(0.01);
            self.handle_window_event(
                events,
                id,
                WindowEvent::MouseWheel {
                    device_id: t.device_id,
                    delta: MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(
                        0.,
                        f64::from(steps * 30. / sensitivity),
                    )),
                    phase: TouchPhase::Moved,
                },
                InputOrigin::User,
            );
            return;
        }
        // Keep the existing catalog tap fallback for layouts without PRI/SEC.
        let clicks = !self.client.mobile.controls.settings.pointer_pri_only || self.catalog_open();
        let position = self.client.mobile.ui.relative_touch(
            t.id,
            at,
            t.phase,
            [self.client.cursor.0, self.client.cursor.1],
            [b.width, b.height],
            self.client.mobile.controls.settings.virtual_mouse_sensitivity,
            !self.client.mobile.ui.mouse_held() && clicks,
        );
        #[cfg(target_os = "ios")]
        horizon_gamecontroller::pocket::track(
            self.client.mobile.ui.preview_finger(),
            self.client.mobile.controls.settings.virtual_mouse_sensitivity,
        );
        // Do not run menu hover/layout again for stationary events. Release still
        // delivers the click below, even if the finger never moved.
        let unchanged = self.client.cursor == (position[0], position[1]);
        if cfg!(target_os = "ios") && unchanged && t.phase == TouchPhase::Moved {
            return;
        }
        self.client.cursor = (position[0], position[1]);
        // Submit on the touch callback, not just when the next world frame is drawn.
        #[cfg(target_os = "ios")]
        if !self.common.ui.hide_gui {
            self.native_pointer(&b);
        }
        self.handle_window_event(
            lp,
            events,
            id,
            WindowEvent::CursorMoved {
                device_id: t.device_id,
                position: self.interface_window_point(self.client.cursor, b.scale),
            },
            InputOrigin::User,
        );
        // A second finger's drag scrolls the screen under the pointer as a finger does on it
        // (`android_menu_touch`'s scroll, 18 GUI pixels a step): with the mouse a list moved
        // only by its thin scrollbar or a Scroll Wheel button (#preview, poarthy 03/12).
        let scrolled = self.client.mobile.ui.take_relative_scroll() / 18.0;
        if scrolled != 0.0 {
            if self.client.screen == Screen::Options {
                self.client.chat_ui.options.finger_scroll_at(
                    &self.client.settings,
                    (b.width, b.height),
                    self.client.cursor,
                    scrolled,
                );
            } else {
                self.handle_window_event(
                    lp,
                    events,
                    id,
                    WindowEvent::MouseWheel {
                        device_id: t.device_id,
                        delta: MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(
                            0.,
                            f64::from(scrolled) * 30.
                                / self.client.settings.mouse_wheel_sensitivity.max(0.01),
                        )),
                        phase: TouchPhase::Moved,
                    },
                    InputOrigin::User,
                );
            }
        }
        if t.phase == TouchPhase::Ended {
            // Starling: in the chat a tap decides the keyboard with the virtual mouse too, by
            // where the finger tapped: off the chat's line puts it away, as without the mouse.
            if !cfg!(target_os = "ios") && self.client.screen == Screen::Chat {
                self.keyboard_after_tap(t, [t.location.x as f32, t.location.y as f32]);
            }
            self.android_virtual_mouse_clicks(events);
        }
    }
    pub(super) fn android_virtual_mouse_clicks(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &dyn super::event_loop::EventLoopCtl,
    ) {
        if !self.client.focused || !self.client.mobile.ui.virtual_mouse {
            self.client.mobile.ui.cancel_relative();
            if self.client.mobile.ui.relative_hold(false) == Some(false) {
                self.android_virtual_button(lp, events, MouseButton::Right, false);
            }
            for right in self.client.mobile.ui.release_all_mouse() {
                if let Some(id) = self.client.window.0.as_ref().map(|w| w.id())
                    && let Err(error) = self.android_menu_mouse(lp, events, id, right, false)
                {
                    log::warn!("Release virtual mouse: {error}");
                }
            }
            return;
        }
        // A hold presses the right button and its lift lets it go (`relative_hold`): the moves
        // between drag with it. The release comes even after the screen closed.
        let in_menu = self.pad_in_menu();
        if let Some(down) = self.client.mobile.ui.relative_hold(in_menu) {
            self.android_virtual_button(lp, events, MouseButton::Right, down);
        }
        if !in_menu {
            return;
        }
        let clicks = !self.client.mobile.controls.settings.pointer_pri_only || self.catalog_open();
        let Some(right) = self.client.mobile.ui.relative_click(clicks) else {
            return;
        };
        let button = if right {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        self.android_virtual_button(lp, events, button, true);
        self.android_virtual_button(lp, events, button, false);
        if !right {
            self.touch_field_click();
            if self.on_text_field(lp) == Some(true) {
                self.android_show_keyboard(lp);
            }
        }
    }
    /// The virtual mouse's button going down or up where the pointer is. Elsewhere than the
    /// inventories it is the window's press (`MouseInput`), which a screen drags under; the
    /// inventories take it through their own path (`android_custom_mouse`), which records it as
    /// held the same way, so the pointer's moves drag the quick craft over their slots too.
    fn android_virtual_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &dyn super::event_loop::EventLoopCtl,
        button: MouseButton,
        down: bool,
    ) {
        if matches!(self.client.screen, Screen::Inventory | Screen::Creative) {
            if let Err(e) = self.android_custom_mouse(lp, button, down) {
                log::warn!("Virtual mouse button: {e}");
            }
        } else if let Some(id) = self.client.window.0.as_ref().map(|w| w.id()) {
            self.handle_window_event(
                lp,
                events,
                id,
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state: if down {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                    button,
                },
                InputOrigin::User,
            );
        }
    }

    /// Starling TODO(sunrise-sync): the legacy (1.8.9) combat rules have no Sunrise home
    /// yet (`pvp_legacy_rules` went with the sync), so the attack recharge always counts.
    fn legacy_rules(&self) -> bool {
        false
    }

    /// Starling TODO(sunrise-sync): `sync_toggle` mirrored buttons into the held keys for
    /// the toggle settings; that input path moved in the sync, so it does nothing yet.
    fn sync_toggle(&mut self, _slot: usize) {}

    /// Starling TODO(sunrise-sync): the crosshair creature pick (`crosshair_entity_hit` and
    /// the replica store) is not wired into a hold yet; a hold aims at the pick only.
    fn held_attack_target(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> sunrise_client_render::android_controls::pocket::HoldTarget {
        use sunrise_client_render::android_controls::pocket::HoldTarget;
        if self.pick(lp).is_some() {
            HoldTarget::Block
        } else {
            HoldTarget::Nothing
        }
    }
}

struct SyntheticLoop;
impl super::event_loop::EventLoopCtl for SyntheticLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {}
}

impl crate::game::ClientGame<'_> {
    pub(super) fn touch_entity_accepts_use(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        if [
            self.boat_hit(lp).map(|h| h.1),
            self.cart_hit(lp).map(|h| h.1),
            self.armor_stand_hit(lp).map(|h| h.1),
            self.frame_hit(lp).map(|h| h.1),
        ]
        .into_iter()
        .flatten()
        .any(|distance| self.before_block(lp, distance))
        {
            return true;
        }
        self.mob_hit(lp)
            .filter(|(_, distance, _)| self.before_block(lp, *distance))
            .is_some_and(|(i, _, _)| {
                self.remote_mob_would_take(lp, i, sunrise_client::first_person::Hand::Main)
                    || self.remote_mob_would_take(lp, i, sunrise_client::first_person::Hand::Off)
            })
    }
    pub(super) fn touch_context_use(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        if self.touch_entity_accepts_use(lp)
            || [
                self.boat_hit(lp).map(|h| h.1),
                self.cart_hit(lp).map(|h| h.1),
                self.armor_stand_hit(lp).map(|h| h.1),
                self.frame_hit(lp).map(|h| h.1),
            ]
            .into_iter()
            .flatten()
            .any(|d| self.before_block(lp, d))
        {
            return true;
        }
        let Some(hit) = self.pick(lp) else {
            return false;
        };
        let state = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        let b = self.res.behaviours();
        let data = b.data(state);
        let p = b.props;
        let table = &b.table;
        use sunrise_world::level::classes::Class;
        data.chain.iter().any(|c| match c {
            Class::Door | Class::TrapDoor => {
                data.set_type.as_ref().is_some_and(|s| s.can_open_by_hand)
            }
            Class::Cake | Class::CandleCake => {
                lp.common.pl.creative
                    || lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .is_some_and(|p| p.health.food.food < 20)
            }
            Class::Composter => table.int(state, p.level) == 8,
            Class::CaveVines | Class::CaveVinesPlant => table.bool(state, p.berries),
            Class::SweetBerryBush => table.int(state, p.age) > 1,
            Class::Repeater | Class::Comparator | Class::DaylightDetector | Class::RedstoneWire => {
                lp.common.pl.mode != sunrise_client::command::args::GameMode::Adventure
            }
            Class::FenceGate
            | Class::Button
            | Class::Lever
            | Class::Note
            | Class::Bell
            | Class::FlowerPot
            | Class::DragonEgg
            | Class::AbstractBed
            | Class::RespawnAnchor
            | Class::AbstractFurnace
            | Class::Anvil
            | Class::Barrel
            | Class::Beacon
            | Class::BrewingStand
            | Class::CartographyTable
            | Class::Chest
            | Class::Crafter
            | Class::CraftingTable
            | Class::Dispenser
            | Class::EnchantingTable
            | Class::EnderChest
            | Class::Grindstone
            | Class::Hopper
            | Class::Loom
            | Class::ShulkerBox
            | Class::Sign
            | Class::SmithingTable
            | Class::Stonecutter
            | Class::Lectern => true,
            _ => false,
        })
    }
}

#[cfg(test)]
mod controls_drawn_tests {
    use super::controls_drawn;

    #[test]
    fn the_in_world_controls_do_not_draw_outside_a_world() {
        // The loading screen's handoff: no menu yet, no player.
        assert!(!controls_drawn(false, false, false));
        // A frame before the controls learned the title is a menu.
        assert!(!controls_drawn(true, false, false));
        assert!(!controls_drawn(false, true, true));
    }

    #[test]
    fn the_controls_draw_in_a_world_and_in_a_menu() {
        assert!(controls_drawn(false, false, true));
        assert!(controls_drawn(true, true, false));
    }
}

#[cfg(test)]
mod scroll_button_tests {
    use super::scroll_button_wheel;
    use sunrise_client::mouse::ScrollWheelHandler;

    fn after(token: &str, selected: i32) -> i32 {
        let wheel = scroll_button_wheel(token).expect("a scroll button");
        ScrollWheelHandler::next_selection(wheel, selected, 9)
    }
    #[test]
    fn up_goes_to_the_slot_before_and_down_to_the_next() {
        assert_eq!(after("mouse.scroll.up", 4), 3);
        assert_eq!(after("mouse.scroll.down", 4), 5);
        // Round the ends of the hotbar.
        assert_eq!(after("mouse.scroll.up", 0), 8);
        assert_eq!(after("mouse.scroll.down", 8), 0);
    fn only_the_two_scroll_buttons_are_wheels() {
        assert_eq!(scroll_button_wheel("mouse.look"), None);
        assert_eq!(scroll_button_wheel("mouse.left"), None);
}
mod hold_use_tests {
    use super::{hold_uses_item, hold_uses_stack};
    fn a_shield_is_never_used_by_a_hold() {
        // A shield: it acts on a use, blocks, and is nothing to eat.
        assert!(!hold_uses_stack(true, true, false));
        // Food, a bow: used.
        assert!(hold_uses_stack(true, false, false));
        // Something that blocks and is also eaten still is.
        assert!(hold_uses_stack(true, true, true));
        // A block or a tool: mined with.
        assert!(!hold_uses_stack(false, false, false));
    fn the_off_hand_is_used_only_where_no_block_is_aimed_at() {
        assert!(hold_uses_item(false, false, true, false));
        assert!(!hold_uses_item(false, false, true, true));
    fn the_main_hand_and_a_rocket_are_used_over_a_block() {
        assert!(hold_uses_item(false, true, false, true));
        assert!(hold_uses_item(true, false, false, true));
        assert!(!hold_uses_item(false, false, false, false));
mod action_key_tests {
    use super::{Screen, action_key_reaches_screen};
    /// An action button's key reaches an inventory (hotbar keys over a slot, Drop), and no other
    /// screen: Jump's Space pressed the focused settings page or row and the moved focus scrolled
    /// the settings' list (#preview 03/12).
    fn an_action_buttons_key_reaches_only_an_inventory() {
        assert!(action_key_reaches_screen(Screen::Inventory, false));
        assert!(action_key_reaches_screen(Screen::Creative, false));
        for screen in [
            Screen::Options,
            Screen::Paused,
            Screen::Chat,
            Screen::Playing,
            Screen::Advancements,
            Screen::Stats,
        ] {
            assert!(!action_key_reaches_screen(screen, false), "{screen:?}");
        }
        assert!(
            !action_key_reaches_screen(Screen::Inventory, true),
            "under the title screen"
        );
mod action_key_screen_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    /// On the settings an action button (Jump, bound to Space) presses no key on the screen: the
    /// key went through `control_key_down` to the settings, which pressed the focused page (its
    /// list back to the top) or row (#preview 03/12). On an inventory a hotbar button's key still
    /// goes to the screen (29/11).
    #[ignore = "daily"]
    fn an_action_button_presses_no_key_on_the_settings() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    game.client.title.0 = None;
                    game.client.screen = Screen::Options;
                    game.android_dispatch_custom_token(lp, "action:key.jump", true);
                    game.android_dispatch_custom_token(lp, "action:key.jump", false);
                    assert!(
                        game.client.touch.pending_keys.is_empty(),
                        "Jump's key went to the settings: {:?}",
                        game.client.touch.pending_keys
                    );
                    game.client.screen = Screen::Inventory;
                    game.android_dispatch_custom_token(lp, "action:key.hotbar.1", true);
                    game.android_dispatch_custom_token(lp, "action:key.hotbar.1", false);
                    assert_eq!(
                        game.client.touch.pending_keys,
                        vec![(KeyCode::Digit1, "down"), (KeyCode::Digit1, "up")],
                        "a hotbar button over an inventory"
                });
            });
        });
    use sunrise_client::items::ItemStack;
    /// A hold on the view never raises a shield, in either hand (#943): it goes up by its button
    /// or by crouching. Food is still eaten: from the main hand anywhere, from the offhand off a
    /// block (#889).
    fn a_hold_never_raises_a_shield() {
                    let slot = game.held_slot(&lp.common);
                    assert!(game.pick(lp).is_none(), "nothing aimed at");
                    lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
                    assert!(!game.mobile_hold_uses_item(lp), "a shield in the offhand");
                    lp.common.pl.offhand = None;
                    *game.stack_in_mut(&mut lp.common, slot) =
                        Some(ItemStack::new("minecraft:shield", 1));
                    assert!(!game.mobile_hold_uses_item(lp), "a shield in the main hand");
                        Some(ItemStack::new("minecraft:apple", 1));
                    assert!(game.mobile_hold_uses_item(lp), "food in the main hand");
                    *game.stack_in_mut(&mut lp.common, slot) = None;
                    lp.common.pl.offhand = Some(ItemStack::new("minecraft:apple", 1));
                    assert!(game.mobile_hold_uses_item(lp), "food in the offhand");
mod menu_button_drag_tests {
    /// A touch button's mouse press in an inventory is held as the window's is, until its release:
    /// the pointer's moves between drag the quick craft (GoyControl's PRI held while the touchpad
    /// moved, #preview Poarthy 02/12).
    fn a_touch_buttons_press_in_an_inventory_is_held_until_its_release() {
                    game.android_custom_mouse(lp, MouseButton::Left, true)
                        .unwrap();
                    assert!(game.client.physical_buttons.contains(&MouseButton::Left));
                    assert_eq!(game.client.drag_button, Some(MouseButton::Left));
                    game.android_custom_mouse(lp, MouseButton::Left, false)
                    assert!(!game.client.physical_buttons.contains(&MouseButton::Left));
                    assert_eq!(game.client.drag_button, None);
                    // The inventory closed under the held button: its release in play lets go too.
                    game.client.screen = Screen::Playing;
                    let _ = game.android_custom_mouse(lp, MouseButton::Left, false);
/// Logs the hub's layout inputs where it is drawn (`side` "draw") and where a touch is tested
/// against it ("hit") when they change: the "H" and "..." buttons were drawn and hit apart on a
/// phone with a camera cutout after sync 7, with no cause found in the code. Each side logs once
/// per change, so the log shows what differs between the two.
fn note_hub_layout(side: &'static str, scale: f32, insets: [f32; 4], width: f32, offset: f32) {
    // Hit testing can run several times between draws. Compare raw geometry
    // before allocating any diagnostic strings; each UI thread owns its layout.
    thread_local! {
        static LAST: std::cell::Cell<[Option<[f32; 7]>; 2]> = const { std::cell::Cell::new([None; 2]) };
    }
    let slot = usize::from(side == "hit");
    let current = [
        scale, insets[0], insets[1], insets[2], insets[3], width, offset,
    ];
    LAST.with(|last| {
        let mut entries = last.get();
        if entries[slot] != Some(current) {
            entries[slot] = Some(current);
            last.set(entries);
            log::info!("Sunrise: touch hub {side}: scale {scale} insets {insets:?} width {width} utility offset {offset}");
        }
    });
}

#[cfg(target_os = "ios")]
impl ClientGame<'_> {
    fn save_hub_flags(&self) {
        use crate::ha_launcher::{HAND_MOTION, HUB_FOLDER, METAL_HUD, SHOW_AI, catalog::Config};
        use std::sync::atomic::Ordering::Relaxed;
        if let Some(dir) = HUB_FOLDER.get() {
            let mut c = Config::load(dir);
            c.metal_hud = METAL_HUD.load(Relaxed);
            c.show_ai_button = SHOW_AI.load(Relaxed);
            c.hand_motion = HAND_MOTION.load(Relaxed);
            c.camera_damping = crate::ha_launcher::CAMERA_DAMPING.load(Relaxed);
            c.simple_fps = self.client.settings.sunrise.overlay == sunrise_client::graphics::Overlay::Fps;
            if let Err(e) = c.save(dir) {
                log::warn!("Hub settings: {e}");
            }
        }
    }

    fn refresh_hub_shortcuts(&mut self) {
        use crate::ha_launcher::{HAND_MOTION, METAL_HUD, SHOW_AI};
        use horizon_gamecontroller::pocket;
        use std::sync::atomic::Ordering::Relaxed;
        let saved = pocket::ui(13, None);
        if saved > 0 {
            let n = saved - 1;
            self.client.mobile.controls.settings.pointer_hotspot = [(n % 101) as u8, (n / 101) as u8];
            let _ = self.client.mobile.controls.settings.save();
        }
        let mut data = [0u8; 50];
        if pocket::stats(&mut data, true) {
            let g = &mut self.client.settings.horizon;
            g.stats_mask = data[49] & 63;
            for (row, bytes) in g.stats_style.iter_mut().zip(data.as_chunks::<7>().0) {
                *row = *bytes;
            }
            g.overlay = sunrise_client::graphics::Overlay::Stats;
            g.save(&Self::game_dir());
            METAL_HUD.store(false, Relaxed);
            self.save_hub_flags();
        }
        let vi = self.client.settings.language == "vi_vn";
        let tr = |a: &'static str, b: &'static str| if vi { a } else { b };
        let flag = |v| {
            if v {
                tr("Bật", "On")
            } else {
                tr("Tắt", "Off")
            }
        };
        let t = &self.client.mobile.controls.settings;
        let overlay = match self.client.settings.sunrise.overlay {
            sunrise_client::graphics::Overlay::Fps => "FPS",
            sunrise_client::graphics::Overlay::Stats => "Stats",
            sunrise_client::graphics::Overlay::Graph => "Graph",
            _ => flag(false),
        };
        self.client.mobile.ui.quick_labels = [
            format!("Metal HUD · {}", flag(METAL_HUD.load(Relaxed))),
            format!("AI · {}", flag(SHOW_AI.load(Relaxed))),
            format!("{} · {overlay}", tr("Bộ đếm", "Counters")),
            tr("Chỉnh HUD ›", "Edit HUD ›").into(),
            tr("Nhập PNG/GIF ›", "Import PNG/GIF ›").into(),
            tr("Thư viện chuột ›", "Cursor gallery ›").into(),
            tr("Chỉnh điểm bấm ›", "Edit hotspot ›").into(),
            format!(
                "{} · {}",
                tr("Đổi kiểu chuột", "Context cursor"),
                flag(self.client.settings.allow_cursor_changes)
            ),
            format!("Hitbox +{}", t.pointer_padding),
            format!(
                "{} · {}",
                tr("Ngưỡng kéo", "Drag threshold"),
                3 + t.pointer_slop.min(9)
            ),
            format!(
                "{} · {}",
                tr("Hoạt ảnh tay", "Hand motion"),
                flag(HAND_MOTION.load(Relaxed))
            ),
            format!(
                "{} · {}",
                tr("Âm bấm", "Click sound"),
                ["1", "2", "3", "4", "5", flag(false)][(pocket::ui(1, None) as usize).min(5)]
            ),
            format!(
                "{} · {}",
                tr("Lắc camera", "Walk bob"),
                ["100%", "65%", "35%", "0%"]
                    [usize::from(crate::ha_launcher::CAMERA_DAMPING.load(Relaxed).min(3))]
            ),
            format!(
                "{} · {}",
                tr("Hiệu ứng menu", "Menu motion"),
                ["1×", "1.7×", "0.6×", flag(false)][(pocket::ui(2, None) as usize).min(3)]
            ),
        ];
    }

    fn hub_shortcut(&mut self, i: usize) {
        use crate::ha_launcher::{HAND_MOTION, METAL_HUD, SHOW_AI};
        use sunrise_client::graphics::Overlay;
        use horizon_gamecontroller::pocket;
        use std::sync::atomic::Ordering::Relaxed;
        let home = sunrise_client::logging::private_home();
        match i {
            0 => {
                METAL_HUD.fetch_xor(true, Relaxed);
            }
            1 => {
                if SHOW_AI.fetch_xor(true, Relaxed) {
                    self.client.ai_panel.open = false;
                }
            }
            2 => {
                METAL_HUD.store(false, Relaxed);
                let g = &mut self.client.settings.horizon;
                g.overlay = match g.overlay {
                    Overlay::Off => Overlay::Fps,
                    Overlay::Fps => Overlay::Graph,
                    Overlay::Graph => Overlay::Stats,
                    _ => Overlay::Off,
                };
                g.save(&Self::game_dir());
            }
            3 => {
                let mut data = [0u8; 50];
                let g = &self.client.settings.horizon;
                for (row, bytes) in g.stats_style.iter().zip(data.as_chunks_mut::<7>().0) {
                    *bytes = *row;
                }
                data[49] = g.stats_mask;
                pocket::stats(&mut data, false);
            }
            4 => {
                horizon_gamecontroller::pick(
                    horizon_gamecontroller::Pick::Files,
                    Box::new(|paths| {
                        for path in paths.iter().take(32) {
                            let _ = sunrise_client::hud::custom_cursor::import(path);
                        }
                        pocket::ui(6, None);
                    }),
                );
            }
            5 => {
                pocket::ui(5, Some(&home));
            }
            6 => {
                let [x, y] = self.client.mobile
                    .controls
                    .settings
                    .pointer_hotspot
                    .map(|v| i32::from(v.min(100)));
                pocket::ui(1000 + x + 101 * y, Some(&home));
            }
            7 => {
                self.client.settings.allow_cursor_changes ^= true;
                self.client.settings.save(&Self::options_path());
            }
            8 | 9 => {
                let t = &mut self.client.mobile.controls.settings;
                if i == 8 {
                    t.pointer_padding = (t.pointer_padding.min(12) + 2) % 14;
                } else {
                    t.pointer_slop = (t.pointer_slop.min(9) + 1) % 10;
                }
                let _ = t.save();
            }
            10 => {
                HAND_MOTION.fetch_xor(true, Relaxed);
            }
            11 => {
                pocket::ui(3, None);
            }
            12 => {
                let damping = &crate::ha_launcher::CAMERA_DAMPING;
                damping.store((damping.load(Relaxed) + 1) % 4, Relaxed);
            }
            13 => {
                pocket::ui(4, None);
            }
            _ => {}
        }
        self.client.mobile.hub_refresh = None;
        if matches!(i, 0..=2 | 10 | 12) {
            self.save_hub_flags();
        }
    }
}
