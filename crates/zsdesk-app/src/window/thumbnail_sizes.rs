//! Keep the Shell thumbnail, checkbox and selection intact. The separate
//! size line is painted from already calculated values, never from file IO.
use super::*;
use std::collections::HashMap;
use windows::Win32::Graphics::Gdi::{
    DrawTextW, GetTextMetricsW, RestoreDC, SaveDC, SelectObject, SetBkMode, DT_CENTER,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, TEXTMETRICW, TRANSPARENT,
};

#[derive(Default)]
pub(super) struct Captions {
    labels: RefCell<HashMap<String, (u64, Rc<[u16]>)>>,
    spacing: Cell<Option<Layout>>,
    #[cfg(test)]
    pub painted: Cell<usize>,
}

#[derive(Clone, Copy)]
struct Layout {
    list: HWND,
    dpi: u32,
    target: i32,
    original: i32,
    applied: i32,
}

fn pack(width: i32, height: i32) -> i32 {
    width | (height << 16)
}

fn axes(value: i32) -> (i32, i32) {
    (value & 0xffff, (value >> 16) & 0xffff)
}

// The Shell can reapply the previous custom spacing while changing views.
// Always derive a complete cell from the bitmap, never add to the current grid.
fn target_spacing(bitmap: i32, dpi: u32) -> i32 {
    let px = bitmap.clamp(16, scale(256, dpi));
    pack(
        (px + scale(24, dpi)).max(scale(88, dpi)),
        px + scale(76, dpi),
    )
}

fn plausible(value: i32, target: i32) -> bool {
    let (w, h) = axes(value);
    let (x, y) = axes(target);
    (16..=x * 5 / 4).contains(&w) && (16..=y * 5 / 4).contains(&h)
}

fn bitmap_size(list: HWND, icon: i32) -> i32 {
    let images = HIMAGELIST(
        unsafe {
            SendMessageW(
                list,
                LVM_GETIMAGELIST,
                Some(WPARAM(LVSIL_NORMAL as usize)),
                None,
            )
        }
        .0,
    );
    let (mut w, mut h) = (0, 0);
    if images.0 != 0
        && unsafe { ImageList_GetIconSize(images, Some(&mut w), Some(&mut h)) }.as_bool()
        && w > 0
        && h > 0
    {
        w.max(h)
    } else {
        icon
    }
}

fn set_spacing(list: HWND, value: i32) -> i32 {
    unsafe {
        SendMessageW(list, LVM_SETICONSPACING, None, Some(LPARAM(value as isize)));
    }
    spacing(list)
}

fn icon_view(list: HWND) -> bool {
    unsafe { GetWindowLongW(list, GWL_STYLE) as u32 & LVS_TYPEMASK == LVS_ICON }
}

pub(super) fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = next;
    }
    format!("{size:.2} {unit}")
}

impl Captions {
    pub fn has_values(&self) -> bool {
        self.spacing.get().is_some()
            && self
                .labels
                .try_borrow()
                .is_ok_and(|labels| !labels.is_empty())
    }
    pub fn clear(&self) {
        self.labels.replace(HashMap::new());
    }
    pub fn insert(&self, path: &std::path::Path, bytes: u64, generation: u64) {
        self.labels.borrow_mut().insert(
            path.to_string_lossy().to_lowercase(),
            (
                generation,
                size_text(bytes).encode_utf16().collect::<Vec<_>>().into(),
            ),
        );
    }
    // Keep the last known value during a same-view refresh. Once the worker
    // finishes, drop entries for removed folders and unavailable totals.
    pub fn finish(&self, generation: u64) -> bool {
        let mut labels = self.labels.borrow_mut();
        let before = labels.len();
        labels.retain(|_, (seen, _)| *seen == generation);
        before != labels.len()
    }
    pub fn redraw(&self) {
        if let Some(layout) = self.spacing.get() {
            let _ = unsafe { InvalidateRect(Some(layout.list), None, false) };
        }
    }
    pub fn get(&self, path: &str) -> Option<Rc<[u16]>> {
        if self.spacing.get().is_none() {
            return None;
        }
        self.labels
            .try_borrow()
            .ok()?
            .get(path)
            .map(|(_, text)| text.clone())
    }
    pub fn detach(&self) {
        if let Some(Layout {
            list,
            dpi,
            target,
            original,
            applied,
        }) = self.spacing.take()
        {
            if unsafe { IsWindow(Some(list)) }.as_bool()
                && icon_view(list)
                && spacing(list) == applied
            {
                let restore = if unsafe { GetDpiForWindow(list) } == dpi {
                    original
                } else {
                    -1
                };
                if !plausible(set_spacing(list, restore), target) && restore != -1 {
                    set_spacing(list, -1);
                }
                let _ = unsafe { InvalidateRect(Some(list), None, false) };
            }
        }
        self.clear();
    }
    pub fn configure(&self, list: HWND, icon: i32) {
        if !icon_view(list) {
            return;
        }
        let current = spacing(list);
        let dpi = unsafe { GetDpiForWindow(list) }.clamp(96, 768);
        let target = target_spacing(bitmap_size(list, icon), dpi);
        let previous = self
            .spacing
            .get()
            .filter(|s| s.list == list && s.dpi == dpi);
        if previous.is_some_and(|s| s.target == target && s.applied == current) {
            return;
        }
        let original = if previous.is_some_and(|s| s.applied == current) {
            -1 // The bitmap changed. The previous native grid belongs to another zoom level.
        } else if plausible(current, target) && current != target {
            current
        } else {
            -1 // Never restore a corrupted or already expanded grid.
        };
        let mut applied = set_spacing(list, target);
        if !plausible(applied, target) {
            // Some scaled list views transform the requested pixel dimensions.
            // Correct once using the readback; never feed the result into the next poll.
            let (x, y) = axes(target);
            let (w, h) = axes(applied);
            if w >= x && h >= y {
                applied = set_spacing(list, pack((x * x + w / 2) / w, (y * y + h / 2) / h));
            }
            if !plausible(applied, target) {
                applied = set_spacing(list, -1);
            }
        }
        self.spacing.set(Some(Layout {
            list,
            dpi,
            target,
            original,
            applied,
        }));
    }
    pub fn draw(&self, list: HWND, dc: HDC, index: usize, caption: &[u16]) {
        if self.spacing.get().is_none_or(|s| s.list != list) {
            return;
        }
        if unsafe { GetWindowLongW(list, GWL_STYLE) } as u32 & LVS_TYPEMASK != LVS_ICON {
            return;
        }
        let get = |kind: u32| {
            let mut r = RECT {
                left: kind as i32,
                ..Default::default()
            };
            (unsafe {
                SendMessageW(
                    list,
                    LVM_GETITEMRECT,
                    Some(WPARAM(index)),
                    Some(LPARAM((&mut r as *mut RECT) as isize)),
                )
            }
            .0 != 0)
                .then_some(r)
        };
        let (Some(icon), Some(label)) = (get(LVIR_ICON), get(LVIR_LABEL)) else {
            return;
        };
        let saved = unsafe { SaveDC(dc) };
        if saved == 0 {
            return;
        }
        unsafe {
            let font = SendMessageW(list, WM_GETFONT, None, None);
            if font.0 != 0 {
                SelectObject(dc, HFONT(font.0 as *mut _).into());
            }
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut tm);
            let h = tm.tmHeight.max(12) + 2;
            let top = label.bottom.max(icon.bottom);
            let width = spacing(list) & 0xffff;
            let center = (icon.left + icon.right) / 2;
            let mut rect = RECT {
                left: center - width / 2 + 2,
                top,
                right: center + width / 2 - 2,
                bottom: top + h,
            };
            let foreground = SendMessageW(list, LVM_GETTEXTCOLOR, None, None).0 as u32;
            if foreground != u32::MAX {
                SetTextColor(dc, COLORREF(foreground));
            }
            SetBkMode(dc, TRANSPARENT);
            let mut buf = [0u16; 32];
            let n = caption.len().min(buf.len());
            buf[..n].copy_from_slice(&caption[..n]);
            let _ = DrawTextW(
                dc,
                &mut buf[..n],
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            #[cfg(test)]
            self.painted.set(self.painted.get() + 1);
            let _ = RestoreDC(dc, saved);
        }
    }
}
fn spacing(list: HWND) -> i32 {
    unsafe { SendMessageW(list, LVM_GETITEMSPACING, Some(WPARAM(0)), None) }.0 as i32
}

#[test]
fn thumbnail_grid_is_bounded_at_high_dpi_and_rejects_stale_gaps() {
    for dpi in [96, 120, 144, 168, 192, 240, 288] {
        for icon in [48, 96, 128, 256] {
            let size = scale(icon, dpi);
            let target = target_spacing(size, dpi);
            let (w, h) = axes(target);
            assert!(w > size && h > size && w <= scale(280, dpi) && h <= scale(332, dpi));
            assert!(!plausible(pack(1580, 1370), target));
            assert!(!plausible(-1, target));
            assert!(plausible(target, target));
        }
    }
}

#[test]
fn thumbnail_refresh_prunes_only_after_replacement() {
    let captions = Captions::default();
    let a = std::path::Path::new("A");
    let b = std::path::Path::new("B");
    captions.insert(a, 10, 1);
    captions.insert(b, 20, 1);
    assert!(!captions.finish(1));
    captions.insert(a, 30, 2);
    assert_eq!(captions.labels.borrow().len(), 2);
    assert!(captions.finish(2));
    assert_eq!(captions.labels.borrow().len(), 1);
    assert_eq!(
        String::from_utf16_lossy(&captions.labels.borrow()["a"].1),
        "30 B"
    );
    assert!(captions.finish(3));
    assert!(captions.labels.borrow().is_empty());
}

#[test]
fn thumbnail_sizes_preserve_empty_and_large_units() {
    assert_eq!(size_text(0), "0 B");
    assert_eq!(size_text(1024), "1.00 KB");
    assert_eq!(size_text(4_144_643_440), "3.86 GB");
    assert_eq!(size_text(6 * 1024 * 1024), "6.00 MB");
}
