//! Starling: "Hitbox size" (the Touch page; this port's issue 11). An attack from the touch
//! controls that just misses a player or a creature still lands on it. The rules, and their
//! tests, are `sunrise_client::android_controls::wide_hits`'s; here is what only the game knows:
//! when the setting applies at all, which bodies there are, and whether one can be seen.
//!
//! It is asked only where an attack is decided (`remote_start_attack`, a tap's and a held
//! Attack button's choice of what they do), never for a use: trading, placing and mining beside
//! a creature stay as exact as they were. And only when the game's own pick found no entity, so
//! an exact hit is never changed.
//!
//! The server is told the entity, as for any hit. This game's own server and a vanilla one
//! check how far its box is, which this keeps to the game's own reach. A server that also checks
//! where the player looked may refuse the hit or punish it: on any server but the player's own
//! it is off unless they turned "On servers too" on, under a warning that says so.
use crate::game::ClientGame;

impl ClientGame<'_> {
    /// The creature an attack now lands on though the crosshair (or the finger) is on none:
    /// its index in `mobs`, and how far its box is from the eyes. None on a build without the
    /// touch controls.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(in crate::game) fn wide_attack_hit(&self) -> Option<(usize, f64)> {
        None
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
pub(in crate::game) fn wide_attack_hit(&self) -> Option<(usize, f64)> {
        // Starling TODO(sunrise-sync): the creature bodies moved to the replica
        // store in the sync; "Hitbox size" needs the turn and the replicas here.
        None
    }

    /// No block between the eyes and `point`, by the outlines the crosshair itself stops at.
    #[cfg(any(target_os = "android", target_os = "ios"))]
fn in_sight(&self, _eye: [f64; 3], _point: [f64; 3]) -> bool {
        // Starling TODO(sunrise-sync): see `wide_attack_hit`.
        true
    }

    /// Whether an attack now lands on an entity: the one the crosshair (or the finger) is on,
    /// or with "Hitbox size" the creature it just misses. What a tap asks, to hit or to use.
pub(in crate::game) fn attack_finds_entity(&self) -> bool {
        // Starling TODO(sunrise-sync): `pick_entity_hit` needs the turn (lp),
        // which this hook does not receive; only the wide hit answers for now.
        self.wide_attack_hit().is_some()
    }
}
