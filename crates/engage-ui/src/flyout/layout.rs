//! DPI-scaled geometry for the fixed-size flyout.
//!
//! Pure arithmetic: no Win32 calls, so the layout can be unit-tested on any
//! host. All source values are pixels at 96 DPI and are scaled with
//! `MulDiv` rounding (nearest, halves up).

pub const WINDOW_WIDTH: i32 = 360;
pub const WINDOW_HEIGHT: i32 = 360;
pub const PADDING: i32 = 16;
pub const GAP: i32 = 12;
pub const HIT_TARGET: i32 = 44;

const PERCENT_HEIGHT: i32 = 44;
const STATE_HEIGHT: i32 = 22;
const PROGRESS_HEIGHT: i32 = 18;
const INFO_HEIGHT: i32 = 20;
const RADIO_GAP: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[cfg(test)]
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    #[cfg(test)]
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    #[cfg(test)]
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub margin: i32,
    pub percent: Rect,
    pub state: Rect,
    pub progress: Rect,
    /// Row shared by the radios, the ceiling/unsupported text, and Repair.
    pub limit_row: Rect,
    pub radios: [Rect; 3],
    pub one_shot: Rect,
    pub autostart: Rect,
    pub info: Rect,
    /// Offline only; reuses the limit row so the action sits under the status.
    pub repair: Rect,
}

/// Windows `MulDiv` for positive values: rounds to the nearest pixel.
pub fn mul_div(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

pub fn compute(dpi: u32) -> Layout {
    let scale = |v: i32| mul_div(v, dpi);
    let pad = scale(PADDING);
    let gap = scale(GAP);
    let width = scale(WINDOW_WIDTH);
    let height = scale(WINDOW_HEIGHT);
    let content = width - pad * 2;

    let mut y = pad;
    let mut next_row = |h: i32| {
        let rect = Rect { x: pad, y, w: content, h: scale(h) };
        y += rect.h + gap;
        rect
    };

    let percent = next_row(PERCENT_HEIGHT);
    let state = next_row(STATE_HEIGHT);
    let progress = next_row(PROGRESS_HEIGHT);
    let limit_row = next_row(HIT_TARGET);
    let one_shot = next_row(HIT_TARGET);
    let autostart = next_row(HIT_TARGET);
    let info = next_row(INFO_HEIGHT);

    let radio_gap = scale(RADIO_GAP);
    let radio_width = (content - radio_gap * 2) / 3;
    let radios = [0, 1, 2].map(|i| Rect {
        x: pad + i * (radio_width + radio_gap),
        y: limit_row.y,
        w: radio_width,
        h: limit_row.h,
    });

    Layout {
        width,
        height,
        margin: pad,
        percent,
        state,
        progress,
        limit_row,
        radios,
        one_shot,
        autostart,
        info,
        repair: limit_row,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mul_div_scales_at_96_120_144() {
        assert_eq!(mul_div(WINDOW_WIDTH, 96), 360);
        assert_eq!(mul_div(WINDOW_WIDTH, 120), 450);
        assert_eq!(mul_div(WINDOW_WIDTH, 144), 540);
        assert_eq!(mul_div(HIT_TARGET, 120), 55);
        assert_eq!(mul_div(1, 120), 1);
        assert_eq!(mul_div(3, 120), 4);
    }

    #[test]
    fn layout_fits_inside_window_at_all_dpis() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            let rows = [l.percent, l.state, l.progress, l.limit_row, l.one_shot, l.autostart, l.info];
            for rect in rows {
                assert!(rect.x >= 0 && rect.y >= 0, "negative origin at {dpi} dpi");
                assert!(rect.right() <= l.width, "row overflows width at {dpi} dpi");
                assert!(rect.bottom() <= l.height, "row overflows height at {dpi} dpi");
            }
            assert!(l.repair.right() <= l.width);
            assert!(l.repair.bottom() <= l.height);
        }
    }

    #[test]
    fn layout_rows_do_not_overlap() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            let rows = [l.percent, l.state, l.progress, l.limit_row, l.one_shot, l.autostart, l.info];
            for (i, a) in rows.iter().enumerate() {
                for b in &rows[i + 1..] {
                    assert!(!a.overlaps(b), "rows overlap at {dpi} dpi");
                }
            }
            assert_eq!(l.repair, l.limit_row);
        }
    }

    #[test]
    fn limit_slots_fit_inside_their_row() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            for rect in l.radios {
                assert!(rect.x >= l.limit_row.x);
                assert!(rect.right() <= l.limit_row.right());
                assert_eq!(rect.h, l.limit_row.h);
            }
            assert!(!l.radios[0].overlaps(&l.radios[1]));
            assert!(!l.radios[1].overlaps(&l.radios[2]));
        }
    }
}
