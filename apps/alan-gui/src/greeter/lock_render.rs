//! Cross-platform ARGB8888 lock-screen pixel renderer & Linux evdev keycode mapper.
//!
//! Renders the exact `#0c0e11` backdrop, centered Alan geometric mark, status ring, masked
//! password dots, and error/busy indicators matching Plymouth and `Board` with zero external
//! graphics/font libraries and zero `unsafe`.

use super::GREETER_BACKDROP_RGB;
use super::state::MAX_DISPLAY_DOTS;

/// Maximum renderable lock output dimension (matches `MAX_SURFACE_DIMENSION`).
pub const MAX_LOCK_SURFACE_DIM: u32 = 16_384;

/// Visual state snapshot rendered onto every locked output surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockVisualState {
    pub dot_count: usize,
    pub busy: bool,
    pub has_error: bool,
}

/// Rendered ARGB8888 frame ready to copy into a Wayland `wl_shm` `memfd`.
#[derive(Debug, Clone)]
pub struct RenderedLockFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Vec<u8>,
}

const fn argb_le(rgb: u32) -> [u8; 4] {
    [
        (rgb & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        ((rgb >> 16) & 0xff) as u8,
        0xff,
    ]
}

const COLOR_BG: [u8; 4] = argb_le(GREETER_BACKDROP_RGB); // #0c0e11
const COLOR_CARD: [u8; 4] = argb_le(0x14181f);
const COLOR_BORDER: [u8; 4] = argb_le(0x292d35);
const COLOR_MARK: [u8; 4] = argb_le(0xe7edf3);
const COLOR_RING_IDLE: [u8; 4] = argb_le(0x3b4352);
const COLOR_RING_ACTIVE: [u8; 4] = argb_le(0x97baff);
const COLOR_RING_BUSY: [u8; 4] = argb_le(0x60a5fa);
const COLOR_ERROR: [u8; 4] = argb_le(0xef4444);
const COLOR_ERROR_WASH: [u8; 4] = argb_le(0x2a1418);
const COLOR_DOT: [u8; 4] = argb_le(0xe7edf3);
const COLOR_DOT_EMPTY: [u8; 4] = argb_le(0x2f3540);

/// Render one ARGB8888 frame of the AlanOS lock screen for an output of `(width, height)`.
pub fn render_lock_frame(
    width: u32,
    height: u32,
    state: LockVisualState,
) -> Option<RenderedLockFrame> {
    if width == 0 || height == 0 || width > MAX_LOCK_SURFACE_DIM || height > MAX_LOCK_SURFACE_DIM {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let total_bytes = usize::try_from(stride.checked_mul(height)?).ok()?;
    let mut pixels = vec![0u8; total_bytes];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&COLOR_BG);
    }

    let w = width as i32;
    let h = height as i32;
    let cx = w / 2;
    let cy = h / 2;
    let mut canvas = PixelCanvas {
        pixels: &mut pixels,
        w,
        h,
    };

    // 1. Centered Alan geometric emblem & status ring above the password pill.
    let mark_cy = (cy - 68).max(48);
    let ring_color = if state.has_error {
        COLOR_ERROR
    } else if state.busy {
        COLOR_RING_BUSY
    } else if state.dot_count > 0 {
        COLOR_RING_ACTIVE
    } else {
        COLOR_RING_IDLE
    };
    canvas.draw_ring(cx, mark_cy, 34, 38, ring_color);
    canvas.draw_alan_mark(cx, mark_cy, 22, COLOR_MARK);

    // 2. Centered password pill (#14181f fill + 1px border).
    let pill_w = 280.min((w - 32).max(48));
    let pill_h = 44.min((h - 32).max(20));
    let pill_x = cx - pill_w / 2;
    let pill_y = (cy + 4).min(h - pill_h - 12).max(0);
    let border_color = if state.has_error {
        COLOR_ERROR
    } else if state.busy {
        COLOR_RING_BUSY
    } else {
        COLOR_BORDER
    };
    canvas.fill_rect(pill_x, pill_y, pill_w, pill_h, COLOR_CARD);
    canvas.stroke_rect(pill_x, pill_y, pill_w, pill_h, border_color);

    // 3. Password dots inside the pill (up to MAX_DISPLAY_DOTS, or centered placeholder dots).
    let dot_cy = pill_y + pill_h / 2;
    let dots = state.dot_count.min(MAX_DISPLAY_DOTS);
    if state.busy {
        let bar_w = (pill_w / 3).max(24);
        canvas.fill_rect(cx - bar_w / 2, dot_cy - 2, bar_w, 4, COLOR_RING_BUSY);
    } else if dots > 0 {
        let max_fit = usize::try_from((pill_w - 28).max(12) / 14).unwrap_or(1);
        let shown = dots.min(max_fit).max(1);
        let step = 14i32;
        let span = (shown as i32 - 1) * step;
        let start_x = cx - span / 2;
        for idx in 0..shown {
            canvas.draw_filled_circle(start_x + (idx as i32) * step, dot_cy, 4, COLOR_DOT);
        }
    } else {
        // Subtle 3-dot idle cue inside the pill.
        for dx in [-14, 0, 14] {
            canvas.draw_filled_circle(cx + dx, dot_cy, 3, COLOR_DOT_EMPTY);
        }
    }

    // 4. Error indicator strip below the pill when auth fails.
    if state.has_error {
        let err_w = (pill_w - 24).max(40);
        let err_h = 8;
        let err_x = cx - err_w / 2;
        let err_y = (pill_y + pill_h + 16).min(h - err_h - 4).max(0);
        canvas.fill_rect(err_x, err_y, err_w, err_h, COLOR_ERROR_WASH);
        canvas.stroke_rect(err_x, err_y, err_w, err_h, COLOR_ERROR);
    }

    Some(RenderedLockFrame {
        width,
        height,
        stride,
        pixels,
    })
}

struct PixelCanvas<'a> {
    pixels: &'a mut [u8],
    w: i32,
    h: i32,
}

impl PixelCanvas<'_> {
    fn put_pixel(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        if let Some(dst) = self.pixels.get_mut(idx..idx + 4) {
            dst.copy_from_slice(&color);
        }
    }

    fn fill_rect(&mut self, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 4]) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(rw).min(self.w);
        let y1 = y.saturating_add(rh).min(self.h);
        for py in y0..y1 {
            let row_start = (py as usize) * (self.w as usize) * 4;
            for px in x0..x1 {
                let off = row_start + (px as usize) * 4;
                if let Some(dst) = self.pixels.get_mut(off..off + 4) {
                    dst.copy_from_slice(&color);
                }
            }
        }
    }

    fn stroke_rect(&mut self, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 4]) {
        if rw <= 0 || rh <= 0 {
            return;
        }
        self.fill_rect(x, y, rw, 1, color);
        self.fill_rect(x, y + rh - 1, rw, 1, color);
        self.fill_rect(x, y, 1, rh, color);
        self.fill_rect(x + rw - 1, y, 1, rh, color);
    }

    fn draw_filled_circle(&mut self, cx: i32, cy: i32, radius: i32, color: [u8; 4]) {
        let r2 = radius * radius;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= r2 {
                    self.put_pixel(cx + dx, cy + dy, color);
                }
            }
        }
    }

    fn draw_ring(&mut self, cx: i32, cy: i32, r_inner: i32, r_outer: i32, color: [u8; 4]) {
        let inner2 = r_inner * r_inner;
        let outer2 = r_outer * r_outer;
        for dy in -r_outer..=r_outer {
            for dx in -r_outer..=r_outer {
                let d2 = dx * dx + dy * dy;
                if d2 >= inner2 && d2 <= outer2 {
                    self.put_pixel(cx + dx, cy + dy, color);
                }
            }
        }
    }

    fn draw_thick_line(&mut self, start: (i32, i32), end: (i32, i32), radius: i32, color: [u8; 4]) {
        let (x0, y0) = start;
        let (x1, y1) = end;
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let steps = dx.max(dy).max(1);
        for step in 0..=steps {
            let x = x0 + (x1 - x0) * step / steps;
            let y = y0 + (y1 - y0) * step / steps;
            self.draw_filled_circle(x, y, radius, color);
        }
    }

    /// Draw the centered geometric Alan "A" emblem matching the NSH greeter & Plymouth splash.
    fn draw_alan_mark(&mut self, cx: i32, cy: i32, half: i32, color: [u8; 4]) {
        let top_y = cy - half;
        let bot_y = cy + half - 2;
        let left_x = cx - (half * 3 / 4);
        let right_x = cx + (half * 3 / 4);
        let bar_y = cy + (half / 4);
        let bar_half = half / 2;

        self.draw_thick_line((cx, top_y), (left_x, bot_y), 2, color);
        self.draw_thick_line((cx, top_y), (right_x, bot_y), 2, color);
        self.draw_thick_line((cx - bar_half, bar_y), (cx + bar_half, bar_y), 2, color);
    }
}

/// Modifier state tracked by the Wayland `wl_keyboard` lock client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LockKeyModifiers {
    pub shift: bool,
    pub caps_lock: bool,
    pub ctrl: bool,
}

/// Semantic lock-screen input action produced from a Linux evdev keycode press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKeyAction {
    Char(char),
    Backspace,
    Clear,
    Submit,
    Ignore,
}

/// Map a Linux evdev keycode (`linux/input-event-codes.h`, as delivered by `wl_keyboard::Key`)
/// plus current modifiers into a lock-screen input action.
pub fn evdev_keycode_to_action(keycode: u32, mods: LockKeyModifiers) -> LockKeyAction {
    // Control shortcuts: Ctrl+U / Ctrl+W clear password buffer; Ctrl+H backspace; Ctrl+M submit.
    if mods.ctrl {
        return match keycode {
            22 | 17 => LockKeyAction::Clear,  // KEY_U / KEY_W
            35 => LockKeyAction::Backspace,   // KEY_H
            50 | 28 => LockKeyAction::Submit, // KEY_M / KEY_ENTER
            1 => LockKeyAction::Clear,        // KEY_ESC
            _ => LockKeyAction::Ignore,
        };
    }

    match keycode {
        1 => LockKeyAction::Clear,        // KEY_ESC
        14 => LockKeyAction::Backspace,   // KEY_BACKSPACE
        28 | 96 => LockKeyAction::Submit, // KEY_ENTER / KEY_KPENTER
        57 => LockKeyAction::Char(' '),   // KEY_SPACE
        // Number row (1..=0, -, =)
        2 => LockKeyAction::Char(if mods.shift { '!' } else { '1' }),
        3 => LockKeyAction::Char(if mods.shift { '@' } else { '2' }),
        4 => LockKeyAction::Char(if mods.shift { '#' } else { '3' }),
        5 => LockKeyAction::Char(if mods.shift { '$' } else { '4' }),
        6 => LockKeyAction::Char(if mods.shift { '%' } else { '5' }),
        7 => LockKeyAction::Char(if mods.shift { '^' } else { '6' }),
        8 => LockKeyAction::Char(if mods.shift { '&' } else { '7' }),
        9 => LockKeyAction::Char(if mods.shift { '*' } else { '8' }),
        10 => LockKeyAction::Char(if mods.shift { '(' } else { '9' }),
        11 => LockKeyAction::Char(if mods.shift { ')' } else { '0' }),
        12 => LockKeyAction::Char(if mods.shift { '_' } else { '-' }),
        13 => LockKeyAction::Char(if mods.shift { '+' } else { '=' }),
        // Punctuation
        26 => LockKeyAction::Char(if mods.shift { '{' } else { '[' }),
        27 => LockKeyAction::Char(if mods.shift { '}' } else { ']' }),
        39 => LockKeyAction::Char(if mods.shift { ':' } else { ';' }),
        40 => LockKeyAction::Char(if mods.shift { '"' } else { '\'' }),
        41 => LockKeyAction::Char(if mods.shift { '~' } else { '`' }),
        43 => LockKeyAction::Char(if mods.shift { '|' } else { '\\' }),
        51 => LockKeyAction::Char(if mods.shift { '<' } else { ',' }),
        52 => LockKeyAction::Char(if mods.shift { '>' } else { '.' }),
        53 => LockKeyAction::Char(if mods.shift { '?' } else { '/' }),
        // Letters (Shift XOR CapsLock)
        other => {
            let letter = match other {
                16 => Some('q'),
                17 => Some('w'),
                18 => Some('e'),
                19 => Some('r'),
                20 => Some('t'),
                21 => Some('y'),
                22 => Some('u'),
                23 => Some('i'),
                24 => Some('o'),
                25 => Some('p'),
                30 => Some('a'),
                31 => Some('s'),
                32 => Some('d'),
                33 => Some('f'),
                34 => Some('g'),
                35 => Some('h'),
                36 => Some('j'),
                37 => Some('k'),
                38 => Some('l'),
                44 => Some('z'),
                45 => Some('x'),
                46 => Some('c'),
                47 => Some('v'),
                48 => Some('b'),
                49 => Some('n'),
                50 => Some('m'),
                _ => None,
            };
            match letter {
                Some(ch) if mods.shift ^ mods.caps_lock => {
                    LockKeyAction::Char(ch.to_ascii_uppercase())
                }
                Some(ch) => LockKeyAction::Char(ch),
                None => LockKeyAction::Ignore,
            }
        }
    }
}
