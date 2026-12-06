//! Modern jewelry-grade CNC machined hardware controls rendered with GPU geometry:
//! - `rotary_knob`: matte bead-blasted machined dial with whisper-fine perimeter etching (`TP-7` / `iPod Classic`)
//! - `speaker_grille`: frameless laser-drilled unibody micro-perforations (`MacBook Pro` / `OP-1 Field`)
//! - `fader_meter`: frameless `TX-6` × Braun vertical precision slider channel
//! - `finish_swatch`: circular anodized aluminum vs obsidian surface finish swatch
//! - `transport_symbol`: razor-sharp silk-screened transport geometry

use std::f32::consts::{FRAC_PI_2, TAU};

use nsh_core::canvas::{CanvasGradient, LineCap};
use nsh_core::prelude::*;

use crate::components::{self, MONO, ink};
use crate::tactile::{Click, play};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Play,
    Stop,
    Send,
}

/// Visual-only CNC-machined matte aluminum rotary dial without an `.on_press` handler,
/// suitable for binding with `SwitchParts::bind`.
pub fn rotary_knob_view(
    diameter: f32,
    angle_deg: impl Fn() -> f32 + 'static,
    accent_tip: bool,
) -> View {
    let painter = move || {
        let dark = components::is_dark();
        let d = diameter;
        let c = d * 0.5;
        let r_seam = d * 0.46;
        let r_dial = d * 0.42;
        let r_inner = d * 0.30;

        let mut p = Painter::new();

        // 1. Razor-thin 1px CNC parting seam directly into the unibody chassis.
        p = p
            .begin_path()
            .arc(c, c, r_seam, 0.0, TAU)
            .stroke_color(components::hexa(if dark { 0xffffff1c } else { 0x0000001e }))
            .line_width(0.8)
            .stroke();

        // 2. Matte bead-blasted machined disc with ultra-gentle overhead falloff.
        let disc_grad = CanvasGradient::linear(point(px(0.0), px(0.0)), point(px(0.0), px(d)))
            .add_color_stop(
                Percentage(0.0),
                components::hex(if dark { 0x26262a } else { 0xf7f7f5 }),
            )
            .add_color_stop(
                Percentage(1.0),
                components::hex(if dark { 0x1a1a1d } else { 0xe5e5e2 }),
            );
        p = p
            .begin_path()
            .arc(c, c, r_dial, 0.0, TAU)
            .fill_style(disc_grad)
            .fill();

        // 3. 36 whisper-delicate micro-etched perimeter tick marks (laser-engraved precision).
        let ticks = 36usize;
        for i in 0..ticks {
            let theta = (i as f32 / ticks as f32) * TAU;
            let light = 0.5 + 0.5 * (theta + 2.356).cos();
            let alpha = if dark {
                0.08 + 0.05 * light
            } else {
                0.07 + 0.05 * (1.0 - light)
            };
            let tick_color = hsla(0.0, 0.0, if dark { 1.0 } else { 0.0 }, alpha);
            let x0 = c + (r_inner + 0.6) * theta.cos();
            let y0 = c + (r_inner + 0.6) * theta.sin();
            let x1 = c + (r_dial - 0.5) * theta.cos();
            let y1 = c + (r_dial - 0.5) * theta.sin();
            p = p
                .begin_path()
                .move_to(x0, y0)
                .line_to(x1, y1)
                .stroke_color(tick_color)
                .line_width(0.65)
                .line_cap(LineCap::Round)
                .stroke();
        }

        // 4. Outer crisp specular chamfer + concentric inner lathe chamfer hairline.
        let chamfer = CanvasGradient::linear(point(px(0.0), px(0.0)), point(px(0.0), px(d)))
            .add_color_stop(
                Percentage(0.0),
                components::hexa(if dark { 0xffffff32 } else { 0xffffffd8 }),
            )
            .add_color_stop(
                Percentage(1.0),
                components::hexa(if dark { 0x00000060 } else { 0x00000024 }),
            );
        p = p
            .begin_path()
            .arc(c, c, r_dial, 0.0, TAU)
            .stroke_style(chamfer)
            .line_width(0.8)
            .stroke()
            .begin_path()
            .arc(c, c, r_inner, 0.0, TAU)
            .stroke_color(components::hexa(if dark { 0xffffff14 } else { 0x00000014 }))
            .line_width(0.65)
            .stroke();

        // 5. Crisp precision indicator notch on the inner machined disc.
        let theta = angle_deg().to_radians() - FRAC_PI_2;
        let ix0 = c + (r_inner * 0.25) * theta.cos();
        let iy0 = c + (r_inner * 0.25) * theta.sin();
        let ix1 = c + (r_inner * 0.85) * theta.cos();
        let iy1 = c + (r_inner * 0.85) * theta.sin();
        let tip_color = if accent_tip {
            ink::klein()
        } else {
            ink::text()
        };
        p.begin_path()
            .move_to(ix0, iy0)
            .line_to(ix1, iy1)
            .stroke_color(tip_color)
            .line_width((d * 0.075).max(1.5))
            .line_cap(LineCap::Round)
            .stroke()
    };

    view()
        .w(px(diameter))
        .h(px(diameter))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .active(|s| s.scale(0.95))
        .child(canvas(painter).w(px(diameter)).h(px(diameter)))
}

/// Precision CNC-machined matte aluminum rotary dial (`TP-7` / `iPod Classic`).
/// Zero chrome gradients, zero black outer moat, zero drop-shadow blob.
pub fn rotary_knob(
    diameter: f32,
    angle_deg: impl Fn() -> f32 + 'static,
    accent_tip: bool,
    action: impl Fn() + 'static,
) -> View {
    rotary_knob_view(diameter, angle_deg, accent_tip).on_press(move || {
        play(Click::Toggle);
        action();
    })
}

/// Frameless laser-drilled acoustic micro-perforations directly on the unibody chassis.
pub fn speaker_grille(
    cols: usize,
    rows: usize,
    pitch: f32,
    hole_r: f32,
    action: impl Fn() + 'static,
) -> View {
    let w = (cols as f32 - 1.0) * pitch + pitch * 1.2;
    let h = (rows as f32 - 1.0) * pitch + pitch * 1.2;
    let pad_x = pitch * 0.6;
    let pad_y = pitch * 0.6;

    let painter = move || {
        let dark = components::is_dark();
        let mut p = Painter::new();
        let hole_fill = components::hex(if dark { 0x050506 } else { 0x2c2c2a });
        let chamfer = components::hexa(if dark { 0xffffff18 } else { 0xffffff88 });

        for r in 0..rows {
            for c in 0..cols {
                let cx = pad_x + c as f32 * pitch;
                let cy = pad_y + r as f32 * pitch;
                p = p
                    .begin_path()
                    .arc(cx + 0.25, cy + 0.35, hole_r, 0.0, TAU)
                    .fill_color(chamfer)
                    .fill()
                    .begin_path()
                    .arc(cx, cy, hole_r, 0.0, TAU)
                    .fill_color(hole_fill)
                    .fill();
            }
        }
        p
    };

    view()
        .w(px(w))
        .h(px(h))
        .cursor_pointer()
        .active(|s| s.opacity(0.85))
        .on_press(move || {
            play(Click::Soft);
            action();
        })
        .child(canvas(painter).w(px(w)).h(px(h)))
}

/// Frameless `TX-6` × Braun vertical precision fader slider channel.
pub fn fader_meter(
    label: &'static str,
    ratio: impl Fn() -> f32 + 'static,
    readout: impl Fn() -> String + 'static,
    accent: bool,
) -> View {
    let painter = move || {
        let dark = components::is_dark();
        let w = 36.0f32;
        let h = 54.0f32;
        let r = ratio().clamp(0.0, 1.0);

        let mut p = Painter::new();

        // Subtle hair-thin right-side graduation ticks.
        for i in 0..=4 {
            let y = 5.0 + (h - 10.0) * (i as f32 / 4.0);
            let tick_w = if i % 2 == 0 { 4.0 } else { 2.5 };
            p = p
                .begin_path()
                .move_to(w - 8.5, y)
                .line_to(w - 8.5 + tick_w, y)
                .stroke_color(components::hexa(if dark { 0xffffff28 } else { 0x00000026 }))
                .line_width(0.7)
                .stroke();
        }

        // Razor-thin 3px vertical recessed slot channel directly on the flat surface.
        let slot_x = 12.5f32;
        let slot_w = 3.0f32;
        let slot_top = 4.5f32;
        let slot_h = h - 9.0;
        let slot = Bounds::new(
            point(px(slot_x), px(slot_top)),
            size(px(slot_w), px(slot_h)),
        );
        p = p
            .begin_path()
            .round_rect(slot, px(1.5))
            .fill_color(components::hex(if dark { 0x050506 } else { 0x1a1a19 }))
            .fill();

        // Fader cap travel (`cap_y` rises as `ratio` grows).
        let cap_h = 6.0f32;
        let cap_w = 16.0f32;
        let cap_x = slot_x + (slot_w - cap_w) * 0.5;
        let usable = slot_h - cap_h;
        let cap_y = slot_top + usable * (1.0 - r);

        // Active Signal / Green filament inside slot below fader cap.
        let fill_top = cap_y + cap_h * 0.5;
        let fill_h = (slot_top + slot_h) - fill_top;
        if fill_h > 1.0 {
            let led = if accent { ink::klein() } else { ink::run() };
            let bar = Bounds::new(
                point(px(slot_x + 0.5), px(fill_top)),
                size(px(slot_w - 1.0), px(fill_h)),
            );
            p = p
                .begin_path()
                .round_rect(bar, px(1.0))
                .fill_color(led)
                .fill();
        }

        // Subtle 1px contact shadow beneath matte porcelain/titanium fader cap.
        let cap_shadow = Bounds::new(
            point(px(cap_x), px(cap_y + 1.0)),
            size(px(cap_w), px(cap_h)),
        );
        p = p
            .begin_path()
            .round_rect(cap_shadow, px(1.5))
            .fill_color(components::hexa(if dark { 0x00000050 } else { 0x0000001c }))
            .fill();

        // Crisp flat matte porcelain/titanium fader cap (zero chrome gradient).
        let cap_rect = Bounds::new(point(px(cap_x), px(cap_y)), size(px(cap_w), px(cap_h)));
        p = p
            .begin_path()
            .round_rect(cap_rect, px(1.5))
            .fill_color(components::hex(if dark { 0x2a2a2f } else { 0xfafaf8 }))
            .fill()
            .begin_path()
            .round_rect(cap_rect, px(1.5))
            .stroke_color(components::hexa(if dark { 0xffffff28 } else { 0x00000028 }))
            .line_width(0.8)
            .stroke();

        // Razor-sharp 1px center notch line.
        let notch_y = cap_y + cap_h * 0.5;
        let notch_color = if accent { ink::klein() } else { ink::text() };
        p.begin_path()
            .move_to(cap_x + 2.5, notch_y)
            .line_to(cap_x + cap_w - 2.5, notch_y)
            .stroke_color(notch_color)
            .line_width(1.0)
            .line_cap(LineCap::Round)
            .stroke()
    };

    view()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .child(
            text(label)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink::faint()),
        )
        .child(canvas(painter).w(px(36.0)).h(px(54.0)))
        .child(
            text(readout)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.5))
                .text_color(ink::text()),
        )
}

/// Circular anodized aluminum / matte obsidian hardware finish swatch (`22×22px`).
pub fn finish_swatch(
    is_dark_swatch: bool,
    selected: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> View {
    let painter = move || {
        let c = 11.0f32;
        let r_ring = 9.8f32;
        let r_disc = 7.4f32;
        let mut p = Painter::new();

        if selected() {
            p = p
                .begin_path()
                .arc(c, c, r_ring, 0.0, TAU)
                .stroke_color(ink::klein())
                .line_width(1.5)
                .stroke();
        } else {
            p = p
                .begin_path()
                .arc(c, c, r_ring, 0.0, TAU)
                .stroke_color(ink::line())
                .line_width(0.8)
                .stroke();
        }

        let fill = components::hex(if is_dark_swatch { 0x17171a } else { 0xecece9 });
        let rim = components::hexa(if is_dark_swatch {
            0xffffff2c
        } else {
            0x00000024
        });
        p.begin_path()
            .arc(c, c, r_disc, 0.0, TAU)
            .fill_color(fill)
            .fill()
            .begin_path()
            .arc(c, c, r_disc, 0.0, TAU)
            .stroke_color(rim)
            .line_width(0.8)
            .stroke()
    };

    view()
        .w(px(22.0))
        .h(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .active(|s| s.scale(0.94))
        .on_press(move || {
            play(Click::Toggle);
            action();
        })
        .child(canvas(painter).w(px(22.0)).h(px(22.0)))
}

/// Circular pigment accent swatch (`22×22px`) for Field (Signal Orange) vs Swiss (Klein Blue).
pub fn accent_swatch(
    color: Hsla,
    selected: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> View {
    let painter = move || {
        let dark = components::is_dark();
        let c = 11.0f32;
        let r_ring = 9.8f32;
        let r_disc = 7.4f32;
        let mut p = Painter::new();

        p = p
            .begin_path()
            .arc(c, c, r_ring, 0.0, TAU)
            .stroke_color(if selected() { color } else { ink::line() })
            .line_width(if selected() { 1.5 } else { 0.8 })
            .stroke();

        let rim = components::hexa(if dark { 0xffffff2c } else { 0x00000024 });
        p.begin_path()
            .arc(c, c, r_disc, 0.0, TAU)
            .fill_color(color)
            .fill()
            .begin_path()
            .arc(c, c, r_disc, 0.0, TAU)
            .stroke_color(rim)
            .line_width(0.8)
            .stroke()
    };

    view()
        .w(px(22.0))
        .h(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .active(|s| s.scale(0.94))
        .on_press(move || {
            play(Click::Toggle);
            action();
        })
        .child(canvas(painter).w(px(22.0)).h(px(22.0)))
}

/// Crisp geometric transport glyph (`▶`, `■`, `→`).
pub fn transport_symbol(kind: TransportKind, color: Hsla, size_px: f32) -> View {
    let painter = move || {
        let s = size_px;
        let mut p = Painter::new();
        match kind {
            TransportKind::Play => {
                p = p
                    .begin_path()
                    .move_to(s * 0.24, s * 0.16)
                    .line_to(s * 0.84, s * 0.50)
                    .line_to(s * 0.24, s * 0.84)
                    .close_path()
                    .fill_color(color)
                    .fill();
            }
            TransportKind::Stop => {
                let b = Bounds::new(
                    point(px(s * 0.2), px(s * 0.2)),
                    size(px(s * 0.6), px(s * 0.6)),
                );
                p = p
                    .begin_path()
                    .round_rect(b, px(1.0))
                    .fill_color(color)
                    .fill();
            }
            TransportKind::Send => {
                p = p
                    .begin_path()
                    .move_to(s * 0.22, s * 0.52)
                    .line_to(s * 0.78, s * 0.52)
                    .line_to(s * 0.54, s * 0.26)
                    .move_to(s * 0.78, s * 0.52)
                    .line_to(s * 0.54, s * 0.78)
                    .stroke_color(color)
                    .line_width(1.3)
                    .line_cap(LineCap::Round)
                    .stroke();
            }
        }
        p
    };
    view()
        .w(px(size_px))
        .h(px(size_px))
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(size_px)).h(px(size_px)))
}

/// Tiny CNC-machined Phillips/hex fastener head for `Field` anodized rack rails.
pub fn rack_screw(diameter: f32) -> View {
    let painter = move || {
        let dark = components::is_dark();
        let d = diameter.max(5.0);
        let c = d * 0.5;
        let r_well = d * 0.48;
        let r_head = d * 0.39;
        let r_slot = d * 0.22;

        let mut p = Painter::new();

        // 1. Subtle counterbore ring into the anodized chassis.
        p = p
            .begin_path()
            .arc(c, c, r_well, 0.0, TAU)
            .stroke_color(components::hexa(if dark { 0xffffff16 } else { 0x0000001e }))
            .line_width(0.65)
            .stroke();

        // 2. Machined bead-blasted fastener head with gentle top-down falloff.
        let head_grad = CanvasGradient::linear(point(px(0.0), px(0.0)), point(px(0.0), px(d)))
            .add_color_stop(
                Percentage(0.0),
                components::hex(if dark { 0x2a2a2f } else { 0xe8e8e4 }),
            )
            .add_color_stop(
                Percentage(1.0),
                components::hex(if dark { 0x18181b } else { 0xd0d0cc }),
            );
        let rim = CanvasGradient::linear(point(px(0.0), px(0.0)), point(px(0.0), px(d)))
            .add_color_stop(
                Percentage(0.0),
                components::hexa(if dark { 0xffffff28 } else { 0xffffffb8 }),
            )
            .add_color_stop(
                Percentage(1.0),
                components::hexa(if dark { 0x00000060 } else { 0x00000028 }),
            );
        p = p
            .begin_path()
            .arc(c, c, r_head, 0.0, TAU)
            .fill_style(head_grad)
            .fill()
            .begin_path()
            .arc(c, c, r_head, 0.0, TAU)
            .stroke_style(rim)
            .line_width(0.65)
            .stroke();

        // 3. Recessed diagonal CNC Phillips cross slot.
        let diag = r_slot * 0.707;
        let slot_color = components::hexa(if dark { 0x070708e0 } else { 0x3b3b38c8 });
        let slot_w = (d * 0.105).max(0.75);
        p.begin_path()
            .move_to(c - diag, c - diag)
            .line_to(c + diag, c + diag)
            .move_to(c + diag, c - diag)
            .line_to(c - diag, c + diag)
            .stroke_color(slot_color)
            .line_width(slot_w)
            .line_cap(LineCap::Round)
            .stroke()
    };

    view()
        .w(px(diameter))
        .h(px(diameter))
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(diameter)).h(px(diameter)))
}

/// Crisp upward triangular `▲` pointer connecting a horizontal blade bottom to the recessed dark bay.
pub fn rack_notch_up(width: f32, height: f32, bay_bg: Hsla, rim: Hsla) -> View {
    let painter = move || {
        let w = width.max(4.0);
        let h = height.max(3.0);
        let mid = w * 0.5;
        let apex_y = 0.6;
        Painter::new()
            .begin_path()
            .move_to(0.0, h)
            .line_to(mid, apex_y)
            .line_to(w, h)
            .close_path()
            .fill_color(bay_bg)
            .fill()
            .begin_path()
            .move_to(0.0, h)
            .line_to(mid, apex_y)
            .line_to(w, h)
            .stroke_color(rim)
            .line_width(1.0)
            .line_cap(LineCap::Round)
            .stroke()
    };

    view()
        .w(px(width))
        .h(px(height))
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(width)).h(px(height)))
}

/// Crisp leftward triangular `◀` pointer connecting a vertical blade edge to the right pull-out dark bay.
pub fn rack_notch_left(width: f32, height: f32, bay_bg: Hsla, rim: Hsla) -> View {
    let painter = move || {
        let w = width.max(3.0);
        let h = height.max(4.0);
        let mid_y = h * 0.5;
        let apex_x = 0.6;
        Painter::new()
            .begin_path()
            .move_to(w, 0.0)
            .line_to(apex_x, mid_y)
            .line_to(w, h)
            .close_path()
            .fill_color(bay_bg)
            .fill()
            .begin_path()
            .move_to(w, 0.0)
            .line_to(apex_x, mid_y)
            .line_to(w, h)
            .stroke_color(rim)
            .line_width(1.0)
            .line_cap(LineCap::Round)
            .stroke()
    };

    view()
        .w(px(width))
        .h(px(height))
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(width)).h(px(height)))
}

/// Ultra-fine subtle micro-dot grid backplate texture for the `Field` recessed dark Project Bay.
pub fn bay_perforated_backdrop() -> View {
    let dims = signal((0.0f32, 0.0f32));
    let painter = move || {
        let dark = components::is_dark();
        let (w, h) = dims.get();
        let mut p = Painter::new();
        if w <= 1.0 || h <= 1.0 {
            return p;
        }
        let pitch = 12.0f32;
        let dot_r = 0.65f32;
        let dot_color = hsla(0.0, 0.0, 1.0, if dark { 0.045 } else { 0.055 });
        let cols = ((w / pitch).ceil() as usize).min(220);
        let rows = ((h / pitch).ceil() as usize).min(140);
        for r in 0..rows {
            let cy = pitch * 0.5 + r as f32 * pitch;
            for c in 0..cols {
                let cx = pitch * 0.5 + c as f32 * pitch;
                p = p
                    .begin_path()
                    .arc(cx, cy, dot_r, 0.0, TAU)
                    .fill_color(dot_color)
                    .fill();
            }
        }
        p
    };

    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .overflow_hidden()
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            let h = b.size.height.0;
            let (pw, ph) = dims.get_untracked();
            if (w - pw).abs() > 1.0 || (h - ph).abs() > 1.0 {
                dims.set((w, h));
            }
        })
        .child(canvas(painter).w_full().h_full())
}

/// Recessed machined bezel + glowing or dim LED lens for Rack blades and bays.
pub fn rack_led(color: Hsla, lit: bool, diameter: f32) -> View {
    let painter = move || {
        let dark = components::is_dark();
        let d = diameter.max(5.0);
        let c = d * 0.5;
        let r_bezel = d * 0.46;
        let r_lens = d * 0.30;

        let mut p = Painter::new();

        // 1. Machined recessed bezel well + hairline top shadow / bottom catchlight.
        p = p
            .begin_path()
            .arc(c, c, r_bezel, 0.0, TAU)
            .fill_color(components::hex(if dark { 0x070709 } else { 0x20201e }))
            .fill()
            .begin_path()
            .arc(c, c, r_bezel, 0.0, TAU)
            .stroke_color(components::hexa(if dark { 0xffffff18 } else { 0x00000034 }))
            .line_width(0.65)
            .stroke();

        if lit {
            // 2. Soft phosphor halo inside the bezel well.
            let halo = CanvasGradient::radial(
                point(px(c), px(c)),
                px(r_lens * 0.4),
                point(px(c), px(c)),
                px(r_bezel),
            )
            .add_color_stop(Percentage(0.0), hsla(color.h, color.s, color.l, 0.42))
            .add_color_stop(Percentage(1.0), hsla(color.h, color.s, color.l, 0.0));
            p = p
                .begin_path()
                .arc(c, c, r_bezel, 0.0, TAU)
                .fill_style(halo)
                .fill();

            // 3. Domed glowing LED lens + crisp specular pinpoint.
            let core = hsla(color.h, color.s, (color.l + 0.22).min(0.96), 1.0);
            let lens_grad = CanvasGradient::radial(
                point(px(c - r_lens * 0.25), px(c - r_lens * 0.25)),
                px(0.2),
                point(px(c), px(c)),
                px(r_lens),
            )
            .add_color_stop(Percentage(0.0), core)
            .add_color_stop(Percentage(1.0), color);
            p = p
                .begin_path()
                .arc(c, c, r_lens, 0.0, TAU)
                .fill_style(lens_grad)
                .fill()
                .begin_path()
                .arc(
                    c - r_lens * 0.26,
                    c - r_lens * 0.26,
                    (r_lens * 0.24).max(0.55),
                    0.0,
                    TAU,
                )
                .fill_color(hsla(0.0, 0.0, 1.0, 0.55))
                .fill();
        } else {
            // Unlit smoked glass lens.
            let dim_lens = hsla(
                color.h,
                color.s * 0.25,
                if dark { 0.20 } else { 0.26 },
                0.72,
            );
            p = p
                .begin_path()
                .arc(c, c, r_lens, 0.0, TAU)
                .fill_color(dim_lens)
                .fill();
        }

        p
    };

    view()
        .w(px(diameter))
        .h(px(diameter))
        .flex()
        .items_center()
        .justify_center()
        .child(canvas(painter).w(px(diameter)).h(px(diameter)))
}
