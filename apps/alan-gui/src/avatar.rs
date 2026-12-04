//! Expressive Alan9 hardware/OS agent avatars rendered with GPU vector geometry.
//! - `AvatarRole::Root`: Leica-inspired optical coordinator aperture core (`/agent/root`)
//! - `AvatarRole::Worker`: deterministic `OP-1` × Grok Bot inspired geometric machine persona
//!   with unique chassis silhouette, eye pair, expression bar, accent pigment, and live mood.

use std::f32::consts::TAU;

use nsh_core::canvas::LineCap;
use nsh_core::prelude::*;

use crate::components::{self, hex, hexa, ink};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarRole {
    Root,
    Worker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarMood {
    Sleeping,
    Idle,
    Running,
    NeedsYou,
    Error,
}

pub fn mood_from_state(state: &str) -> AvatarMood {
    match state.trim().to_ascii_lowercase().as_str() {
        "working" | "running" => AvatarMood::Running,
        "needs you" | "paused" => AvatarMood::NeedsYou,
        "disconnected" | "paused_error" | "error" => AvatarMood::Error,
        "idle" | "active" | "ok" | "ready" | "attaching" => AvatarMood::Idle,
        _ => AvatarMood::Sleeping,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChassisKind {
    RoundedBox,
    OctagonLens,
    RadioAntenna,
    CircularDial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EyeStyle {
    TwinOptics,
    VisorSlit,
    AsymmetricAperture,
    SquareLeds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouthStyle {
    WaveBar,
    DotMatrix,
    DashNotch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PersonaSpec {
    accent_rgb: u32,
    chassis: ChassisKind,
    eyes: EyeStyle,
    mouth: MouthStyle,
}

const ACCENT_PALETTE: [u32; 6] = [
    0x3b82f6, // cobalt
    0xf97316, // signal amber
    0x22c55e, // emerald
    0xeab308, // ochre
    0x818cf8, // indigo
    0xec4899, // magenta telemetry
];

fn hash_seed(seed: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn persona_for(seed: &str) -> PersonaSpec {
    let h = hash_seed(seed);
    let accent_rgb = ACCENT_PALETTE[(h as usize) % ACCENT_PALETTE.len()];
    let chassis = match (h >> 8) % 4 {
        0 => ChassisKind::RoundedBox,
        1 => ChassisKind::OctagonLens,
        2 => ChassisKind::RadioAntenna,
        _ => ChassisKind::CircularDial,
    };
    let eyes = match (h >> 16) % 4 {
        0 => EyeStyle::TwinOptics,
        1 => EyeStyle::VisorSlit,
        2 => EyeStyle::AsymmetricAperture,
        _ => EyeStyle::SquareLeds,
    };
    let mouth = match (h >> 24) % 3 {
        0 => MouthStyle::WaveBar,
        1 => MouthStyle::DotMatrix,
        _ => MouthStyle::DashNotch,
    };
    PersonaSpec {
        accent_rgb,
        chassis,
        eyes,
        mouth,
    }
}

fn paint_root_core(s: f32, mood: AvatarMood, dark: bool) -> Painter {
    let c = s * 0.5;
    let r_outer = s * 0.44;
    let r_ring = s * 0.27;
    let r_iris = s * 0.13;
    let mut p = Painter::new();

    if matches!(mood, AvatarMood::Running | AvatarMood::NeedsYou) {
        let halo = if mood == AvatarMood::NeedsYou {
            ink::wait()
        } else {
            ink::klein()
        };
        p = p
            .begin_path()
            .arc(c, c, s * 0.47, 0.0, TAU)
            .stroke_color(halo)
            .line_width((s * 0.055).max(1.0))
            .stroke();
    }

    // Leica-style dark optical lens barrel
    let barrel = hex(if dark { 0x1e1e22 } else { 0x18181b });
    let rim = hexa(if dark { 0xffffff32 } else { 0x00000038 });
    p = p
        .begin_path()
        .arc(c, c, r_outer, 0.0, TAU)
        .fill_color(barrel)
        .fill()
        .begin_path()
        .arc(c, c, r_outer, 0.0, TAU)
        .stroke_color(rim)
        .line_width(0.8)
        .stroke();

    // Machined silver aperture ring + 4 cardinal crosshair marks
    let inner_rim = hexa(0xffffff42);
    p = p
        .begin_path()
        .arc(c, c, r_ring, 0.0, TAU)
        .stroke_color(inner_rim)
        .line_width((s * 0.04).max(0.75))
        .stroke();

    let tick_a = r_ring + s * 0.04;
    let tick_b = r_outer - s * 0.06;
    for angle in [
        0.0f32,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
        4.712389,
    ] {
        p = p
            .begin_path()
            .move_to(c + tick_a * angle.cos(), c + tick_a * angle.sin())
            .line_to(c + tick_b * angle.cos(), c + tick_b * angle.sin())
            .stroke_color(hexa(0xffffff36))
            .line_width(0.7)
            .line_cap(LineCap::Round)
            .stroke();
    }

    // Central luminous optical pupil reflecting mood
    match mood {
        AvatarMood::Sleeping => p
            .begin_path()
            .arc(c, c, r_iris, 0.0, TAU)
            .stroke_color(hexa(0xffffff5c))
            .line_width((s * 0.05).max(0.9))
            .stroke(),
        AvatarMood::Idle => p
            .begin_path()
            .arc(c, c, r_iris, 0.0, TAU)
            .fill_color(ink::run())
            .fill(),
        AvatarMood::Running => p
            .begin_path()
            .arc(c, c, r_iris * 1.12, 0.0, TAU)
            .fill_color(ink::klein())
            .fill(),
        AvatarMood::NeedsYou => p
            .begin_path()
            .arc(c, c, r_iris * 1.15, 0.0, TAU)
            .fill_color(ink::wait())
            .fill(),
        AvatarMood::Error => p
            .begin_path()
            .arc(c, c, r_iris * 1.12, 0.0, TAU)
            .fill_color(ink::danger())
            .fill(),
    }
}

fn paint_worker_bot(s: f32, spec: PersonaSpec, mood: AvatarMood, dark: bool) -> Painter {
    let mut p = Painter::new();
    let accent = hex(spec.accent_rgb);
    let body_bg = hex(if dark { 0x202025 } else { 0x18181b });
    let edge = match mood {
        AvatarMood::Running => ink::klein(),
        AvatarMood::NeedsYou => ink::wait(),
        AvatarMood::Error => ink::danger(),
        AvatarMood::Idle => hexa(if dark { 0xffffff32 } else { 0x0000003a }),
        AvatarMood::Sleeping => hexa(if dark { 0xffffff1c } else { 0x00000024 }),
    };

    let cx = s * 0.5;
    let body_top = if spec.chassis == ChassisKind::RadioAntenna {
        s * 0.22
    } else {
        s * 0.10
    };
    let body_left = s * 0.10;
    let body_w = s * 0.80;
    let body_h = s - body_top - s * 0.08;
    let face_cy = body_top + body_h * 0.44;

    // 1. Silhouette chassis
    match spec.chassis {
        ChassisKind::RoundedBox => {
            let b = Bounds::new(
                point(px(body_left), px(body_top)),
                size(px(body_w), px(body_h)),
            );
            p = p
                .begin_path()
                .round_rect(b, px(s * 0.20))
                .fill_color(body_bg)
                .fill()
                .begin_path()
                .round_rect(b, px(s * 0.20))
                .stroke_color(edge)
                .line_width((s * 0.045).max(0.8))
                .stroke();
        }
        ChassisKind::OctagonLens => {
            let l = body_left;
            let r = body_left + body_w;
            let t = body_top;
            let bot = body_top + body_h;
            let cut = body_w * 0.24;
            p = p
                .begin_path()
                .move_to(l + cut, t)
                .line_to(r - cut, t)
                .line_to(r, t + cut)
                .line_to(r, bot - cut)
                .line_to(r - cut, bot)
                .line_to(l + cut, bot)
                .line_to(l, bot - cut)
                .line_to(l, t + cut)
                .close_path()
                .fill_color(body_bg)
                .fill()
                .begin_path()
                .move_to(l + cut, t)
                .line_to(r - cut, t)
                .line_to(r, t + cut)
                .line_to(r, bot - cut)
                .line_to(r - cut, bot)
                .line_to(l + cut, bot)
                .line_to(l, bot - cut)
                .line_to(l, t + cut)
                .close_path()
                .stroke_color(edge)
                .line_width((s * 0.045).max(0.8))
                .stroke();
        }
        ChassisKind::RadioAntenna => {
            p = p
                .begin_path()
                .move_to(cx, s * 0.09)
                .line_to(cx, body_top)
                .stroke_color(hexa(0xffffff66))
                .line_width((s * 0.05).max(0.9))
                .line_cap(LineCap::Round)
                .stroke()
                .begin_path()
                .arc(cx, s * 0.08, (s * 0.055).max(1.0), 0.0, TAU)
                .fill_color(if mood == AvatarMood::Sleeping {
                    hexa(0xffffff50)
                } else {
                    accent
                })
                .fill();
            let b = Bounds::new(
                point(px(body_left), px(body_top)),
                size(px(body_w), px(body_h)),
            );
            p = p
                .begin_path()
                .round_rect(b, px(s * 0.18))
                .fill_color(body_bg)
                .fill()
                .begin_path()
                .round_rect(b, px(s * 0.18))
                .stroke_color(edge)
                .line_width((s * 0.045).max(0.8))
                .stroke();
        }
        ChassisKind::CircularDial => {
            p = p
                .begin_path()
                .arc(cx, cx, s * 0.42, 0.0, TAU)
                .fill_color(body_bg)
                .fill()
                .begin_path()
                .arc(cx, cx, s * 0.42, 0.0, TAU)
                .stroke_color(edge)
                .line_width((s * 0.045).max(0.8))
                .stroke();
        }
    }

    // 2. Expressive eyes
    let eye_color = match mood {
        AvatarMood::Sleeping => hexa(0xf4f4f270),
        AvatarMood::Running => hex(0xffffff),
        AvatarMood::NeedsYou => ink::wait(),
        AvatarMood::Error => ink::danger(),
        AvatarMood::Idle => hex(0xf4f4f2),
    };
    let lx = cx - s * 0.145;
    let rx = cx + s * 0.145;

    if mood == AvatarMood::Sleeping {
        let ew = s * 0.085;
        p = p
            .begin_path()
            .move_to(lx - ew * 0.5, face_cy)
            .line_to(lx + ew * 0.5, face_cy)
            .move_to(rx - ew * 0.5, face_cy)
            .line_to(rx + ew * 0.5, face_cy)
            .stroke_color(eye_color)
            .line_width((s * 0.065).max(1.0))
            .line_cap(LineCap::Round)
            .stroke();
    } else {
        match spec.eyes {
            EyeStyle::TwinOptics => {
                let er = (s * 0.07).max(1.1);
                let ey_h = (s * 0.16).max(2.0);
                for x in [lx, rx] {
                    let b = Bounds::new(
                        point(px(x - er * 0.65), px(face_cy - ey_h * 0.5)),
                        size(px(er * 1.3), px(ey_h)),
                    );
                    p = p
                        .begin_path()
                        .round_rect(b, px(er * 0.6))
                        .fill_color(eye_color)
                        .fill();
                }
            }
            EyeStyle::VisorSlit => {
                let vw = s * 0.44;
                let vh = (s * 0.10).max(1.8);
                let b = Bounds::new(
                    point(px(cx - vw * 0.5), px(face_cy - vh * 0.5)),
                    size(px(vw), px(vh)),
                );
                p = p
                    .begin_path()
                    .round_rect(b, px(vh * 0.5))
                    .fill_color(if mood == AvatarMood::Running {
                        accent
                    } else {
                        eye_color
                    })
                    .fill();
            }
            EyeStyle::AsymmetricAperture => {
                p = p
                    .begin_path()
                    .arc(lx, face_cy, (s * 0.085).max(1.3), 0.0, TAU)
                    .fill_color(accent)
                    .fill()
                    .begin_path()
                    .arc(rx, face_cy, (s * 0.055).max(0.9), 0.0, TAU)
                    .fill_color(eye_color)
                    .fill();
            }
            EyeStyle::SquareLeds => {
                let sq = (s * 0.11).max(1.6);
                for x in [lx, rx] {
                    let b = Bounds::new(
                        point(px(x - sq * 0.5), px(face_cy - sq * 0.5)),
                        size(px(sq), px(sq)),
                    );
                    p = p
                        .begin_path()
                        .round_rect(b, px(0.6))
                        .fill_color(eye_color)
                        .fill();
                }
            }
        }
    }

    // 3. Lower expression / signal indicator
    let mouth_y = body_top + body_h * 0.75;
    let mouth_color = match mood {
        AvatarMood::Sleeping => hexa(0xffffff38),
        AvatarMood::Running => ink::klein(),
        AvatarMood::NeedsYou => ink::wait(),
        AvatarMood::Error => ink::danger(),
        AvatarMood::Idle => accent,
    };
    match spec.mouth {
        MouthStyle::WaveBar => {
            let mw = if mood == AvatarMood::Running {
                s * 0.28
            } else {
                s * 0.18
            };
            p = p
                .begin_path()
                .move_to(cx - mw * 0.5, mouth_y)
                .line_to(cx + mw * 0.5, mouth_y)
                .stroke_color(mouth_color)
                .line_width((s * 0.06).max(1.0))
                .line_cap(LineCap::Round)
                .stroke();
        }
        MouthStyle::DotMatrix => {
            let dr = (s * 0.036).max(0.7);
            for dx in [-s * 0.10, 0.0, s * 0.10] {
                p = p
                    .begin_path()
                    .arc(cx + dx, mouth_y, dr, 0.0, TAU)
                    .fill_color(mouth_color)
                    .fill();
            }
        }
        MouthStyle::DashNotch => {
            let pr = (s * 0.05).max(0.9);
            p = p
                .begin_path()
                .arc(cx, mouth_y, pr, 0.0, TAU)
                .fill_color(mouth_color)
                .fill();
        }
    }

    p
}

/// Deterministic GPU-vector avatar for Alan9 `Root` coordinators and child/workstream `Worker`s.
pub fn agent_avatar(
    seed: impl Into<String>,
    role: AvatarRole,
    state: impl Fn() -> String + 'static,
    size_px: f32,
) -> View {
    let seed = seed.into();
    let spec = persona_for(&seed);
    let painter = move || {
        let dark = components::is_dark();
        let mood = mood_from_state(&state());
        match role {
            AvatarRole::Root => paint_root_core(size_px, mood, dark),
            AvatarRole::Worker => paint_worker_bot(size_px, spec, mood, dark),
        }
    };
    view()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(size_px)).h(px(size_px)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persona_is_deterministic_and_distinct() {
        assert_eq!(persona_for("api-refactor"), persona_for("api-refactor"));
        assert_ne!(persona_for("api-refactor"), persona_for("docs-audit"));
        assert_eq!(mood_from_state("working"), AvatarMood::Running);
        assert_eq!(mood_from_state("needs you"), AvatarMood::NeedsYou);
        assert_eq!(mood_from_state("sleeping"), AvatarMood::Sleeping);
        assert_eq!(mood_from_state("idle"), AvatarMood::Idle);
        assert_eq!(mood_from_state("paused_error"), AvatarMood::Error);
    }
}
