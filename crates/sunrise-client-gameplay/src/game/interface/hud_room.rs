//! The HUD's `Room` this frame (`docs/ui-kit.md`): what vanilla's HUD shows that overlays keep
//! clear of. `hud` empties it each frame and `hud_layers` fills it in before the world's HUD
//! draws, into `ui.room`.
#[path = "hud_room/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use crate::game::ClientGame;
use sunrise_client::hud_kit::room::{Keep, Room};
use sunrise_client::{boss_overlay, hud_layout, hud_overlays};

impl ClientGame<'_> {
    /// What the HUD shows on a `w` x `h` GUI px view this frame, as keep-outs: the boss bars
    /// while the HUD shows (`show_hud`: not F1), as wide as the bar or its
    /// widest name.
    pub(in crate::game::client_side) fn hud_room(&self, w: f32, h: f32, show_hud: bool) -> Room {
        let mut room = Room::new(w, h);
        if !show_hud {
            return room;
        }
        let (wi, hi) = (w as i32, h as i32);
        let bars = self.client.boss_overlay.bars(boss_overlay::now_millis());
        let drawn = hud_overlays::boss_bars_drawn(hi, bars.len());
        if drawn > 0 {
            let font = &self.client.gui.atlas.font;
            let half = bars[..drawn]
                .iter()
                .map(|b| (hud_layout::width(font, &b.name.resolve_legacy()) + 1) / 2)
                .fold(hud_overlays::BOSS_BAR_WIDTH / 2, i32::max);
            let bottom = hud_overlays::boss_bars_bottom(hi, bars.len());
            // Starling: where Raised has put the boss bars, and how big it draws them. Hidden,
            // they keep nothing out, except where Raised's editor shows them dimmed.
            let look = self.raised_look(sunrise_client::raised::BOSSBAR);
            if !look.hidden || self.raised_recording() {
                let shift = self
                    .raised_shift(sunrise_client::raised::BOSSBAR)
                    .map(|v| v as f32);
                room.add(
                    Keep::BossBars,
                    boss_keep(wi, half, bottom, shift, look.factor()),
                );
            }
        }
        room
    }

    /// Reserve from the visible top of a status layer's body, vanilla or replaced, down to
    /// the bottom of the view. Surrounding hook draws do not count.
    pub fn keep_status_rows(&mut self, top: f32, w: f32, h: f32) {
        if top < self.client.chat_ui.room.bottom() {
            let half = hud_overlays::HOTBAR_HALF_WIDTH;
            self.client.chat_ui.room.add(
                Keep::StatusRows,
                [
                    ((w as i32) / 2 - half) as f32,
                    top,
                    (2 * half) as f32,
                    h - top,
                ],
            );
        }
    }

    /// An overlay holds the middle of the view. The 2D and F3 crosshairs, the chat's lines,
    /// the toasts and the first-person hands give way to it.
    pub(in crate::game::client_side) fn overlay_holds_view(&self) -> bool {
        false
    }

    /// The hands drawn in first person this frame: none while an overlay holds the view, as the
    /// radial menu's tiles sit where they are.
    pub(in crate::game::client_side) fn hands_shown(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> [bool; 2] {
        if self.overlay_holds_view() {
            [false; 2]
        } else {
            self.hands_to_render(lp)
        }
    }
}

/// The keep-out of the boss bars in a view `wi` GUI px wide: `half` the width of the widest bar or
/// name, `bottom` the lowest edge of the bars (from the view's top). Raised draws them `factor`
/// times their size about the middle of their top edge (where the first name's top is), and moves
/// them by `shift`. At a factor of one, as the game lays them out.
fn boss_keep(wi: i32, half: i32, bottom: i32, shift: [f32; 2], factor: f32) -> [f32; 4] {
    let [dx, dy] = shift;
    // The first bar's name sits 9 px above the bar.
    let top = (hud_overlays::BOSS_BAR_TOP - 9) as f32;
    let half = half as f32 * factor;
    let bottom = top + (bottom as f32 - top) * factor;
    [
        (wi / 2) as f32 - half + dx,
        dy.max(0.0),
        2.0 * half,
        // Moved down, the bars' height is the same from `y`; moved up, what is left of them below
        // the view's top.
        (bottom + dy.min(0.0)).max(0.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How the keep-out was made before the bars could be drawn at another size.
    fn boss_keep_before(wi: i32, half: i32, bottom: i32, [dx, dy]: [f32; 2]) -> [f32; 4] {
        [
            (wi / 2 - half) as f32 + dx,
            dy.max(0.0),
            (2 * half) as f32,
            (bottom as f32 + dy.min(0.0)).max(0.0),
        ]
    }

    #[test]
    fn the_boss_bars_keep_out_is_as_it_was_at_full_size() {
        for wi in [320, 427, 569, 852, 1001] {
            for half in [91, 100, 143, 260] {
                for bottom in [17, 36, 55] {
                    for shift in [[0.0, 0.0], [12.0, 7.0], [-30.0, -20.0], [-1000.0, -1000.0]] {
                        assert_eq!(
                            boss_keep(wi, half, bottom, shift, 1.0),
                            boss_keep_before(wi, half, bottom, shift),
                            "{wi} {half} {bottom} {shift:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_boss_bars_keep_out_is_as_big_as_they_are_drawn_about_the_middle_of_their_top() {
        let full = boss_keep(427, 91, 17, [0.0, 0.0], 1.0);
        assert_eq!(full, [122.0, 0.0, 182.0, 17.0]);
        // Half the size: half as wide, round the middle of the view; the bottom comes up toward
        // the top of the name (3 px down), not the screen's top.
        let half = boss_keep(427, 91, 17, [0.0, 0.0], 0.5);
        assert_eq!(half, [167.5, 0.0, 91.0, 10.0]);
        assert!(
            (half[0] + half[2] / 2.0 - 213.0).abs() < 1e-3,
            "still centred"
        );
        // One and a half times: wider and lower, and the moves are not sized.
        let big = boss_keep(427, 91, 17, [0.0, 0.0], 1.5);
        assert_eq!(big, [76.5, 0.0, 273.0, 24.0]);
        let moved = boss_keep(427, 91, 17, [10.0, 6.0], 0.5);
        assert_eq!([moved[0] - 10.0, moved[1] - 6.0], [half[0], half[1]]);
        assert_eq!(moved[2], half[2]);
        // Moved up past the top, what is left of the bars' height is below it.
        let up = boss_keep(427, 91, 17, [0.0, -6.0], 0.5);
        assert_eq!((up[1], up[3]), (0.0, 4.0));
        // Never a negative size, however far up.
        assert_eq!(boss_keep(427, 91, 17, [0.0, -500.0], 0.3)[3], 0.0);
        // Smaller keeps out less, at every step of the scale.
        let mut last = f32::MAX;
        for scale in (30..=150).rev().step_by(10) {
            let keep = boss_keep(427, 91, 36, [0.0, 0.0], scale as f32 / 100.0);
            assert!(keep[2] < last, "{scale}");
            last = keep[2];
            assert!(keep[2] > 0.0 && keep[3] > 0.0, "{scale}");
        }
    }
}
