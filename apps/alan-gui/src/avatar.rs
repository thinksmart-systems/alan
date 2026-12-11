//! Quiet geometric agent marks.
//!
//! `Root` is a ring; workers are a rounded square tinted by a deterministic hue
//! derived from the agent path. A state dot sits at the corner. No faces,
//! personas or mood animation: the mark only helps tell agents apart.

use nsh_core::prelude::*;

use crate::components::{self, ink, status_led};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarRole {
    Root,
    Worker,
}

fn hash_seed(seed: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Deterministic hue in degrees for a worker seed.
fn hue_for(seed: &str) -> f32 {
    (hash_seed(seed) % 360) as f32
}

/// Small geometric mark identifying an agent, with a status dot.
pub fn agent_avatar(
    seed: impl Into<String>,
    role: AvatarRole,
    state: impl Fn() -> String + 'static,
    size_px: f32,
) -> View {
    let seed = seed.into();
    let hue = hue_for(&seed) / 360.0;
    let dot = (size_px * 0.36).max(5.0);
    let body = match role {
        AvatarRole::Root => view()
            .w(px(size_px))
            .h(px(size_px))
            .rounded(px(size_px / 2.0))
            .border_2()
            .border_color(ink::muted()),
        AvatarRole::Worker => {
            let (s, l, a) = if components::is_dark() {
                (0.55, 0.62, 0.9)
            } else {
                (0.55, 0.52, 0.85)
            };
            view()
                .w(px(size_px))
                .h(px(size_px))
                .rounded(px(size_px * 0.28))
                .bg(hsla(hue, s, l, a))
        }
    };
    view()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .child(body)
        .child(
            view()
                .absolute()
                .right(px(-1.5))
                .bottom(px(-1.5))
                .w(px(dot))
                .h(px(dot))
                .rounded(px(dot / 2.0))
                .border_2()
                .border_color(ink::window())
                .bg(move || status_led(&state())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_hue_is_deterministic_and_distinct() {
        assert_eq!(hue_for("api-refactor"), hue_for("api-refactor"));
        assert_ne!(hue_for("api-refactor"), hue_for("docs-audit"));
        assert!((0.0..360.0).contains(&hue_for("anything")));
    }
}
