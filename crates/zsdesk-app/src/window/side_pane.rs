//! Keep both right-side panes in the host's logical coordinates. Shell details
//! still have their own splitter when the user chooses the native pane.
use super::*;

const DETAILS_MIN: i32 = 120;
const PREVIEW_MIN: i32 = 96;

impl WindowState {
    pub(super) fn adjustable_details(&self) -> bool {
        let ui = &self.session.ui;
        ui.show_details
            && !ui.show_preview
            && !self.columns.active
            && !ui.system_details_pane
            && self.picker.is_none()
    }

    pub(super) fn native_details(&self) -> bool {
        self.session.ui.show_details && !self.columns.active && !self.adjustable_details()
    }
}

pub(super) fn drag_width(
    initial: i32,
    anchor: i32,
    x: i32,
    dpi: u32,
    details_or_columns: bool,
) -> i32 {
    let pixels = i64::from(initial) + i64::from(anchor) - i64::from(x);
    let dpi = i64::from(dpi.max(1));
    let min = if details_or_columns {
        DETAILS_MIN
    } else {
        PREVIEW_MIN
    };
    ((pixels * 96 + dpi / 2) / dpi).clamp(i64::from(min), 10000) as i32
}

pub(super) fn split(
    area: LayoutRect,
    dpi: u32,
    details: bool,
    preferred: Option<i32>,
) -> (LayoutRect, Option<LayoutRect>) {
    let s = |n| scale(n, dpi);
    if area.width <= s(240) {
        return (area, None);
    }
    let min = if details { DETAILS_MIN } else { PREVIEW_MIN };
    let default = if details {
        s(268)
    } else {
        (area.width / 3).clamp(s(280), s(520))
    };
    let width = preferred
        .map_or(default, |dip| s(dip.clamp(min, 10000)))
        .min(area.width - s(160));
    let panel = LayoutRect::new(area.right() - width, area.y, width, area.height);
    let files = LayoutRect::new(area.x, area.y, area.width - width - s(8), area.height);
    (files, Some(panel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_k_at_250_percent_allows_a_300_pixel_details_pane() {
        let dpi = 240;
        let area = LayoutRect::new(550, 280, 3290, 1800);
        let (_, initial) = split(area, dpi, true, None);
        let initial = initial.unwrap();
        assert_eq!(initial.width, 670);
        let width = drag_width(initial.width, initial.x, 3900, dpi, true);
        let (files, panel) = split(area, dpi, true, Some(width));
        let panel = panel.unwrap();
        assert_eq!((width, panel.width, panel.right()), (120, 300, 3840));
        assert_eq!(files.right() + 20, panel.x);
        assert_eq!(split(area, dpi, false, Some(96)).1.unwrap().width, 240);
    }
    #[test]
    fn saved_pane_width_survives_monitor_changes_and_a_narrow_parent() {
        for dpi in [96, 120, 144, 168, 192, 240, 288, 360] {
            for width in [120, 155, 200, 268, 340] {
                let px = scale(width, dpi);
                assert_eq!(drag_width(px, 123, 123, dpi, true), width);
                let wide = LayoutRect::new(0, 10, scale(1100, dpi), 600);
                assert_eq!(split(wide, dpi, true, Some(width)).1.unwrap().width, px);
                let narrow = LayoutRect::new(0, 10, scale(300, dpi), 600);
                let (files, panel) = split(narrow, dpi, true, Some(width));
                assert!(files.width >= scale(150, dpi));
                assert_eq!(panel.unwrap().right(), narrow.right());
            }
        }
    }
}
