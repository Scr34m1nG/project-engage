//! DPI-scaled geometry for the neo-brutalist datasheet flyout.
//!
//! Pure arithmetic: no Win32 calls, so the sheet can be unit-tested on any
//! host. All source values are pixels at 96 DPI and are scaled with
//! `MulDiv` rounding (nearest, halves up).
//!
//! Window = 3 px card border + 400x500 content + 6 px hard shadow = 412x512.

pub const CONTENT_WIDTH: i32 = 400;
pub const CONTENT_HEIGHT: i32 = 572;
pub const BORDER: i32 = 3;
pub const SHADOW: i32 = 6;
pub const WINDOW_WIDTH: i32 = CONTENT_WIDTH + BORDER * 2 + SHADOW;
pub const WINDOW_HEIGHT: i32 = CONTENT_HEIGHT + BORDER * 2 + SHADOW;
pub const ANCHOR_MARGIN: i32 = 8;

const TOP_PAD: i32 = 12;
const GAP: i32 = 12;
const HEADER_HEIGHT: i32 = 44;
const HERO_HEIGHT: i32 = 92;
const GRID_ROW_HEIGHT: i32 = 36;
const HEALTH_HEIGHT: i32 = 28;
const SCHEDULE_HEIGHT: i32 = 44;
const CONTROL_ROW_HEIGHT: i32 = 44;
const INFO_HEIGHT: i32 = 20;
const INSET: i32 = 4;
const CELL_PAD_X: i32 = 8;
const TITLE_BLOCK_WIDTH: i32 = 148;
const CHIP_WIDTH: i32 = 122;
const LIMIT_LABEL_WIDTH: i32 = 106;
/// Caption band of the limit row, above the trackbar.
const LIMIT_NOTE_TOP: i32 = 3;
const LIMIT_NOTE_HEIGHT: i32 = 13;
const SLIDER_HEIGHT: i32 = 24;
/// Right-aligned `85%` beside the trackbar.
const SLIDER_VALUE_WIDTH: i32 = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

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
    pub window: Rect,
    pub card: Rect,
    pub shadow: Rect,
    pub content: Rect,
    /// Section rows are used by the paint pass and the layout tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub header: Rect,
    pub title_block: Rect,
    pub chip: Rect,
    pub version: Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    pub hero: Rect,
    pub percent: Rect,
    pub limit: Rect,
    pub state: Rect,
    pub power: Rect,
    pub grid: Rect,
    pub grid_cells: [[Rect; 2]; 4],
    pub grid_labels: [[Rect; 2]; 4],
    pub grid_values: [[Rect; 2]; 4],
    pub grid_rule: Rect,
    /// Health strip attached directly under the data grid.
    pub health: Rect,
    pub health_cells: [Rect; 4],
    pub health_labels: [Rect; 4],
    pub health_values: [Rect; 4],
    /// Schedule row attached under the health strip.
    pub schedule: Rect,
    pub schedule_state: Rect,
    pub schedule_detail: Rect,
    pub schedule_button: Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    pub controls: Rect,
    pub controls_rule: Rect,
    pub limit_label: Rect,
    pub limit_note: Rect,
    pub radios: [Rect; 2],
    pub slider: Rect,
    pub slider_value: Rect,
    pub one_shot: Rect,
    pub autostart: Rect,
    /// Offline only; replaces the limit and one-shot rows.
    pub repair: Rect,
    pub info: Rect,
    pub info_rule: Rect,
    pub margin: i32,
}

/// Windows `MulDiv` for positive values: rounds to the nearest pixel.
pub fn mul_div(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

/// Bottom-right placement clamped to the work area, so a 200% sheet
/// (1024 px tall) still starts at the work-area top instead of off-screen.
pub fn anchor(window: (i32, i32), margin: i32, work: Rect) -> (i32, i32) {
    (
        (work.right() - window.0 - margin).max(work.x),
        (work.bottom() - window.1 - margin).max(work.y),
    )
}

pub fn compute(dpi: u32) -> Layout {
    let s = |v: i32| mul_div(v, dpi);

    let card = Rect {
        x: 0,
        y: 0,
        w: s(CONTENT_WIDTH + BORDER * 2),
        h: s(CONTENT_HEIGHT + BORDER * 2),
    };
    let shadow = Rect {
        x: s(SHADOW),
        y: s(SHADOW),
        w: card.w,
        h: card.h,
    };
    let window = Rect {
        x: 0,
        y: 0,
        w: card.w + s(SHADOW),
        h: card.h + s(SHADOW),
    };
    let content = Rect {
        x: s(BORDER),
        y: s(BORDER),
        w: s(CONTENT_WIDTH),
        h: s(CONTENT_HEIGHT),
    };

    let header = Rect {
        x: content.x,
        y: content.y + s(TOP_PAD),
        w: content.w,
        h: s(HEADER_HEIGHT),
    };
    let title_block = Rect {
        x: header.x + s(INSET),
        y: header.y + s(INSET),
        w: s(TITLE_BLOCK_WIDTH),
        h: header.h - s(INSET * 2),
    };
    let chip = Rect {
        x: header.right() - s(INSET) - s(CHIP_WIDTH),
        y: header.y + s(INSET),
        w: s(CHIP_WIDTH),
        h: header.h - s(INSET * 2),
    };
    let version = Rect {
        x: title_block.right() + s(INSET),
        y: header.y + s(INSET),
        w: chip.x - title_block.right() - s(INSET * 2),
        h: header.h - s(INSET * 2),
    };

    let hero = Rect {
        x: content.x,
        y: header.bottom() + s(GAP),
        w: content.w,
        h: s(HERO_HEIGHT),
    };
    let percent = Rect {
        x: hero.x + s(CELL_PAD_X),
        y: hero.y + s(2),
        w: s(220),
        h: s(44),
    };
    let limit = Rect {
        x: percent.x,
        y: percent.bottom(),
        w: percent.w,
        h: s(14),
    };
    let state = Rect {
        x: percent.x,
        y: limit.bottom(),
        w: hero.w - s(CELL_PAD_X * 2),
        h: s(18),
    };
    let power = Rect {
        x: percent.x,
        y: state.bottom(),
        w: hero.w - s(CELL_PAD_X * 2),
        h: s(14),
    };

    let grid = Rect {
        x: content.x,
        y: hero.bottom() + s(GAP),
        w: content.w,
        h: s(GRID_ROW_HEIGHT * 4),
    };
    let cell_w = grid.w / 2;
    let cell_h = grid.h / 4;
    let mut grid_cells = [[Rect::default(); 2]; 4];
    let mut grid_labels = [[Rect::default(); 2]; 4];
    let mut grid_values = [[Rect::default(); 2]; 4];
    for (r, row) in grid_cells.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = Rect {
                x: grid.x + c as i32 * cell_w,
                y: grid.y + r as i32 * cell_h,
                w: cell_w,
                h: cell_h,
            };
            grid_labels[r][c] = Rect {
                x: cell.x + s(CELL_PAD_X),
                y: cell.y + s(4),
                w: cell.w - s(CELL_PAD_X * 2),
                h: s(12),
            };
            grid_values[r][c] = Rect {
                x: cell.x + s(CELL_PAD_X),
                y: cell.y + s(17),
                w: cell.w - s(CELL_PAD_X * 2),
                h: s(17),
            };
        }
    }

    let grid_rule = Rect {
        x: content.x,
        y: grid.y - s(6),
        w: content.w,
        h: s(3),
    };

    let health = Rect {
        x: grid.x,
        y: grid.bottom(),
        w: grid.w,
        h: s(HEALTH_HEIGHT),
    };
    // HEALTH gets the widest cell so `NOT REPORTED` is never ellipsized.
    let mut health_cells = [Rect::default(); 4];
    let mut cell_x = health.x;
    for (i, width) in [124, 100, 76, 100].iter().enumerate() {
        let cell_w = if i == 3 {
            health.right() - cell_x
        } else {
            s(*width)
        };
        health_cells[i] = Rect {
            x: cell_x,
            y: health.y,
            w: cell_w,
            h: health.h,
        };
        cell_x += cell_w;
    }
    let mut health_labels = [Rect::default(); 4];
    let mut health_values = [Rect::default(); 4];
    for (i, cell) in health_cells.iter().enumerate() {
        health_labels[i] = Rect {
            x: cell.x + s(6),
            y: cell.y + s(3),
            w: cell.w - s(12),
            h: s(11),
        };
        health_values[i] = Rect {
            x: cell.x + s(6),
            y: health_labels[i].bottom(),
            w: cell.w - s(12),
            h: s(12),
        };
    }

    let schedule = Rect {
        x: health.x,
        y: health.bottom(),
        w: health.w,
        h: s(SCHEDULE_HEIGHT),
    };
    let schedule_button_x = schedule.right() - s(154);
    let schedule_button = Rect {
        x: schedule_button_x,
        y: schedule.y,
        w: schedule.right() - schedule_button_x,
        h: schedule.h,
    };
    let schedule_state = Rect {
        x: schedule.x + s(8),
        y: schedule.y + s(5),
        w: schedule.w - s(170),
        h: s(14),
    };
    let schedule_detail = Rect {
        x: schedule_state.x,
        y: schedule.y + s(22),
        w: schedule_state.w,
        h: s(14),
    };

    let controls = Rect {
        x: content.x,
        y: schedule.bottom() + s(GAP),
        w: content.w,
        h: s(CONTROL_ROW_HEIGHT * 3),
    };    let controls_rule = Rect {
        x: content.x,
        y: controls.y - s(6),
        w: content.w,
        h: s(3),
    };
    let limit_label = Rect {
        x: controls.x + s(INSET),
        y: controls.y + s(INSET),
        w: s(LIMIT_LABEL_WIDTH),
        h: s(CONTROL_ROW_HEIGHT - INSET * 2),
    };

    let radio_x = controls.x + s(121);
    let radio_gap = s(INSET);
    let radio_w = (controls.right() - s(INSET) - radio_x - radio_gap) / 2;
    let radios = [0, 1].map(|i| Rect {
        x: radio_x + i as i32 * (radio_w + radio_gap),
        y: controls.y,
        w: radio_w,
        h: s(CONTROL_ROW_HEIGHT),
    });
    // Caption band first, trackbar band under it: the two never overlap and
    // both fit inside the 44 px control row.
    let limit_note = Rect {
        x: radio_x,
        y: controls.y + s(LIMIT_NOTE_TOP),
        w: controls.right() - s(INSET) - radio_x,
        h: s(LIMIT_NOTE_HEIGHT),
    };
    let slider_value = Rect {
        x: controls.right() - s(INSET) - s(SLIDER_VALUE_WIDTH),
        y: limit_note.bottom() + s(1),
        w: s(SLIDER_VALUE_WIDTH),
        h: s(SLIDER_HEIGHT),
    };
    let slider = Rect {
        x: radio_x,
        y: slider_value.y,
        w: slider_value.x - s(INSET) - radio_x,
        h: slider_value.h,
    };

    let one_shot = Rect {
        x: controls.x + s(CELL_PAD_X),
        y: controls.y + s(CONTROL_ROW_HEIGHT),
        w: controls.w - s(CELL_PAD_X * 2),
        h: s(CONTROL_ROW_HEIGHT),
    };
    let autostart = Rect {
        x: one_shot.x,
        y: controls.y + s(CONTROL_ROW_HEIGHT * 2),
        w: one_shot.w,
        h: s(CONTROL_ROW_HEIGHT),
    };
    let repair = Rect {
        x: one_shot.x,
        y: controls.y,
        w: one_shot.w,
        h: s(CONTROL_ROW_HEIGHT),
    };

    let info = Rect {
        x: content.x,
        y: controls.bottom() + s(GAP),
        w: content.w,
        h: s(INFO_HEIGHT),
    };
    let info_rule = Rect {
        x: content.x,
        y: info.y - s(6),
        w: content.w,
        h: s(3),
    };

    Layout {
        window,
        card,
        shadow,
        content,
        header,
        title_block,
        chip,
        version,
        hero,
        percent,
        limit,
        state,
        power,
        grid,
        grid_cells,
        grid_labels,
        grid_values,
        grid_rule,
        health,
        health_cells,
        health_labels,
        health_values,
        schedule,
        schedule_state,
        schedule_detail,
        schedule_button,
        controls,
        controls_rule,
        limit_label,
        limit_note,
        radios,
        slider,
        slider_value,
        one_shot,
        autostart,
        repair,
        info,
        info_rule,
        margin: s(ANCHOR_MARGIN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child_rects(l: &Layout) -> Vec<Rect> {
        let mut rects = vec![
            l.header,
            l.title_block,
            l.chip,
            l.version,
            l.hero,
            l.percent,
            l.limit,
            l.state,
            l.power,
            l.grid,
            l.health,
            l.schedule,
            l.schedule_state,
            l.schedule_detail,
            l.schedule_button,
            l.controls,
            l.limit_label,
            l.limit_note,
            l.slider,
            l.slider_value,
            l.one_shot,
            l.autostart,
            l.repair,
            l.info,
        ];
        for row in &l.grid_cells {
            rects.extend_from_slice(row);
        }
        for row in &l.grid_labels {
            rects.extend_from_slice(row);
        }
        for row in &l.grid_values {
            rects.extend_from_slice(row);
        }
        rects.extend_from_slice(&l.health_cells);
        rects.extend_from_slice(&l.health_labels);
        rects.extend_from_slice(&l.health_values);
        rects.extend_from_slice(&l.radios);
        rects
    }

    #[test]
    fn window_and_shadow_geometry_at_96_dpi() {
        let l = compute(96);
        assert_eq!((l.window.w, l.window.h), (412, 584));
        assert_eq!((l.card.w, l.card.h), (406, 578));
        assert_eq!(l.shadow, Rect { x: 6, y: 6, w: 406, h: 578 });
        assert_eq!(l.content, Rect { x: 3, y: 3, w: 400, h: 572 });
        assert_eq!(l.shadow.right(), l.window.w);
        assert_eq!(l.shadow.bottom(), l.window.h);
        assert_eq!(l.margin, 8);
    }

    #[test]
    fn layout_fits_inside_content_at_all_dpis() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            for rect in child_rects(&l) {
                assert!(rect.x >= l.content.x, "left overflow at {dpi} dpi");
                assert!(rect.y >= l.content.y, "top overflow at {dpi} dpi");
                assert!(rect.right() <= l.content.right(), "right overflow at {dpi} dpi");
                assert!(
                    rect.bottom() <= l.content.bottom(),
                    "bottom overflow at {dpi} dpi"
                );
            }
            assert_eq!(l.window.w, l.card.w + mul_div(SHADOW, dpi));
            assert_eq!(l.window.h, l.card.h + mul_div(SHADOW, dpi));
        }
    }

    #[test]
    fn layout_rows_do_not_overlap() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            let sections = [l.header, l.hero, l.grid, l.health, l.schedule, l.controls, l.info];
            for (i, a) in sections.iter().enumerate() {
                for b in &sections[i + 1..] {
                    assert!(!a.overlaps(b), "sections overlap at {dpi} dpi");
                }
            }
            for row in &l.grid_cells {
                assert!(!row[0].overlaps(&row[1]), "grid cells overlap at {dpi} dpi");
            }
            assert!(!l.radios[0].overlaps(&l.radios[1]));
        }
    }

    #[test]
    fn grid_cells_tile_the_grid() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            assert_eq!(l.grid_cells[0][0].x, l.grid.x);
            assert_eq!(l.grid_cells[0][0].y, l.grid.y);
            assert_eq!(l.grid_cells[3][1].right(), l.grid.right());
            assert_eq!(l.grid_cells[3][1].bottom(), l.grid.bottom());
            for (r, row) in l.grid_cells.iter().enumerate() {
                for (c, cell) in row.iter().enumerate() {
                    let label = l.grid_labels[r][c];
                    let value = l.grid_values[r][c];
                    assert!(label.x >= cell.x && label.right() <= cell.right());
                    assert!(value.x >= cell.x && value.right() <= cell.right());
                    assert!(label.bottom() <= value.y);
                    assert!(value.bottom() <= cell.bottom());
                }
            }
        }
    }

    #[test]
    fn health_strip_attaches_to_the_grid_and_tiles() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            assert_eq!(l.health.x, l.grid.x);
            assert_eq!(l.health.w, l.grid.w);
            assert_eq!(l.health.y, l.grid.bottom());
            assert_eq!(l.health_cells[0].x, l.health.x);
            assert_eq!(l.health_cells[3].right(), l.health.right());
            for (i, cell) in l.health_cells.iter().enumerate() {
                assert!(cell.y >= l.health.y && cell.bottom() <= l.health.bottom());
                if i > 0 {
                    assert_eq!(cell.x, l.health_cells[i - 1].right());
                }
                let label = l.health_labels[i];
                let value = l.health_values[i];
                assert!(label.x >= cell.x && label.right() <= cell.right());
                assert!(value.x >= cell.x && value.right() <= cell.right());
                assert!(label.bottom() <= value.y);
                assert!(value.bottom() <= cell.bottom());
            }
        }
    }

    #[test]
    fn schedule_row_attaches_to_health_and_holds_the_button() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            assert_eq!(l.schedule.x, l.health.x);
            assert_eq!(l.schedule.w, l.health.w);
            assert_eq!(l.schedule.y, l.health.bottom());
            assert!(l.schedule_state.right() <= l.schedule_button.x);
            assert!(l.schedule_detail.right() <= l.schedule_button.x);
            assert!(l.schedule_state.bottom() <= l.schedule_detail.y);
            assert!(l.schedule_detail.bottom() <= l.schedule.bottom());
            assert_eq!(l.schedule_button.right(), l.schedule.right());
            assert_eq!(l.schedule_button.bottom(), l.schedule.bottom());
        }
    }

    #[test]
    fn control_rows_and_radios_fit() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            assert!(l.radios[0].x >= l.controls.x);
            assert!(l.radios[1].right() <= l.controls.right() - mul_div(INSET, dpi));
            assert!(l.limit_label.right() <= l.radios[0].x);
            assert!(l.limit_note.x >= l.limit_label.right());
            assert!(l.limit_note.right() <= l.controls.right());
            assert!(l.one_shot.y >= l.controls.y);
            assert!(l.autostart.y >= l.one_shot.bottom());
            assert!(l.autostart.bottom() <= l.controls.bottom());
            assert_eq!(l.repair.y, l.controls.y);
            assert_eq!(l.repair.h, l.one_shot.h);
        }
    }

    #[test]
    fn slider_band_fits_the_limit_row_without_overlaps() {
        for dpi in [96, 120, 144, 192] {
            let l = compute(dpi);
            let gutter = mul_div(INSET, dpi);

            // Inside the row, under the caption band, above the one-shot row.
            assert!(l.slider.x >= l.limit_label.right(), "slider under label at {dpi}");
            assert!(l.slider.y >= l.limit_note.bottom(), "slider over note at {dpi}");
            assert!(
                l.slider.bottom() <= l.one_shot.y,
                "slider clipped at the row bottom at {dpi}"
            );
            assert!(
                l.slider.y >= l.controls.y + mul_div(LIMIT_NOTE_TOP, dpi),
                "slider above the caption gutter at {dpi}"
            );

            // The value label takes the right edge; the trackbar keeps a gutter.
            assert!(l.slider.right() <= l.slider_value.x - gutter);
            assert_eq!(l.slider_value.right(), l.controls.right() - gutter);
            assert_eq!(l.slider_value.y, l.slider.y);
            assert_eq!(l.slider_value.h, l.slider.h);

            // No rect of the band collides with the label block or the caption.
            assert!(!l.slider.overlaps(&l.limit_label));
            assert!(!l.slider.overlaps(&l.limit_note));
            assert!(!l.slider_value.overlaps(&l.limit_label));
            assert!(!l.slider_value.overlaps(&l.limit_note));

            // Both radios tile the control area the slider uses.
            assert_eq!(l.radios[0].x, l.slider.x);
            assert!(l.radios[0].w > 0 && l.radios[1].w > 0);
            assert_eq!(l.radios[0].w, l.radios[1].w);
        }
    }

    #[test]
    fn slider_row_numbers_at_96_dpi() {
        let l = compute(96);
        assert_eq!(l.window, Rect { x: 0, y: 0, w: 412, h: 584 });
        assert_eq!(l.slider, Rect { x: 124, y: l.slider.y, w: 207, h: 24 });
        assert_eq!(l.slider_value, Rect { x: 335, y: l.slider.y, w: 64, h: 24 });
        assert_eq!(l.limit_note, Rect { x: 124, y: l.controls.y + 3, w: 275, h: 13 });
        assert_eq!(l.slider.y, l.controls.y + 17);
        assert_eq!(l.radios[0], Rect { x: 124, y: l.controls.y, w: 135, h: 44 });
        assert_eq!(l.radios[1], Rect { x: 263, y: l.controls.y, w: 135, h: 44 });
    }

    #[test]
    fn anchor_clamps_into_work_area() {
        let work = Rect { x: 0, y: 0, w: 1920, h: 1032 };
        assert_eq!(anchor((412, 512), 8, work), (1500, 512));

        let tall = Rect { x: 0, y: 0, w: 1920, h: 1040 };
        assert_eq!(anchor((824, 1024), 16, tall), (1080, 0));

        let short = Rect { x: 0, y: 0, w: 1920, h: 1030 };
        assert_eq!(anchor((824, 1024), 16, short), (1080, 0));

        let offset = Rect { x: 100, y: 50, w: 800, h: 600 };
        assert_eq!(anchor((412, 512), 8, offset), (480, 130));

        // 200% sheet is 1080 px tall; a 1040 px work area clamps it to the top
        // instead of dropping it off-screen.
        let low_work = Rect { x: 0, y: 0, w: 1920, h: 1040 };
        assert_eq!(anchor((824, 1080), 16, low_work), (1080, 0));
    }
}
