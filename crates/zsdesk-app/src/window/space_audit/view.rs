//! ZSDesk utility-window chrome. Native report controls carry the content;
//! the shared dialog renderer supplies command buttons and the app palette.
use super::*;
use crate::utility_panel::{composite, dialog_palette, rgb, DialogButtons};
use std::{
    cell::Cell,
    time::{Duration, Instant, SystemTime},
};
use windows::Win32::Graphics::Gdi::*;
use zsdesk_core::model::explorer::ColorScheme;
use zsdesk_ui::theme::{Mode as ThemeMode, Palette};
use zsdesk_windows::theme;

pub(super) struct Appearance {
    pub palette: Cell<Palette>,
    pub contrast: Cell<bool>,
    pub buttons: Rc<DialogButtons>,
    pub clock: Instant,
    percent: Cell<u16>,
    last: Cell<Instant>,
    stamp: Cell<Option<SystemTime>>,
    scheme: Cell<ColorScheme>,
}
fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}
fn resolve(scheme: ColorScheme, standalone: bool) -> Palette {
    let dark = if standalone {
        theme::configure_color_scheme(scheme)
    } else {
        theme::menus_dark()
    };
    dialog_palette(dark && !theme::high_contrast())
}
impl Appearance {
    pub fn new(profile: &Path, owner: HWND) -> Self {
        let ui = crate::storage::load(profile)
            .map(|s| s.ui)
            .unwrap_or_default();
        let scheme = ui.appearance.color_scheme;
        Self {
            buttons: Default::default(),
            clock: Instant::now(),
            palette: Cell::new(resolve(scheme, owner.is_invalid())),
            contrast: Cell::new(theme::high_contrast()),
            percent: Cell::new(ui.interface_text_percent),
            last: Cell::new(Instant::now()),
            stamp: Cell::new(modified(profile)),
            scheme: Cell::new(scheme),
        }
    }
    pub fn scaled(&self, dpi: u32) -> u32 {
        (dpi.max(96) * u32::from(self.percent.get().clamp(100, 150)) + 50) / 100
    }
    pub fn paint(&self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if !matches!(
            msg,
            WM_ERASEBKGND | WM_PRINTCLIENT | WM_CTLCOLORBTN | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT
        ) {
            return None;
        }
        let p = self.palette.get();
        let dc = HDC(wp.0 as _);
        unsafe {
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, rgb(p.layer));
            if matches!(msg, WM_ERASEBKGND | WM_PRINTCLIENT) {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                FillRect(dc, &r, brush);
                return Some(LRESULT(1));
            }
            let id = GetDlgCtrlID(HWND(lp.0 as _)) as usize;
            let fg = if matches!(id, TITLE | SUMMARY | 106 | ALL | 107) {
                p.text
            } else {
                p.text_secondary
            };
            SetTextColor(dc, composite(fg, p.layer));
            SetBkColor(dc, rgb(p.layer));
            Some(LRESULT(brush.0 as isize))
        }
    }
}
pub(super) fn popup(
    hwnd: HWND,
    button: HWND,
    entries: Vec<(usize, String, bool)>,
) -> Option<usize> {
    use crate::flyout_menu::{show, MenuAnchor, MenuBounds};
    use zsdesk_ui::menus::{entry, menu, MenuItemSpec};
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(button, &mut rect).ok()?;
    }
    let spec = menu(
        entries
            .into_iter()
            .map(|(id, title, active)| {
                if id == 0 {
                    MenuItemSpec::Separator
                } else {
                    entry(&title, &id.to_string(), active, false)
                }
            })
            .collect(),
    );
    show(
        hwnd,
        &spec,
        MenuAnchor::Below(MenuBounds::new(
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
        )),
        theme::menus_dark(),
    )?
    .parse()
    .ok()
}
pub(super) fn menu(hwnd: HWND, button: HWND, has_folder: bool) -> Option<usize> {
    popup(
        hwnd,
        button,
        [
            (ZIP, "仅核对 ZIP"),
            (VERSIONS, "仅检查多版本"),
            (DUPLICATES, "仅查重大文件"),
            (CURRENT, "目录占用（只读）"),
            (0, ""),
            (PRESETS, "开发环境占用（只读）"),
            (APPLICATIONS, "系统与应用占用（只读）"),
        ]
        .into_iter()
        .map(|(id, label)| {
            (
                id,
                tr(label).to_owned(),
                has_folder || matches!(id, PRESETS | APPLICATIONS),
            )
        })
        .collect(),
    )
}
impl State {
    pub(super) fn check_profile(&mut self) {
        if self.visual.last.get().elapsed() < Duration::from_secs(1) {
            return;
        }
        self.visual.last.set(Instant::now());
        if modified(&self.profile) != self.visual.stamp.get()
            || !self.owner.is_invalid()
                && theme::menus_dark() != (self.visual.palette.get().mode == ThemeMode::Dark)
        {
            self.refresh_style(false);
        }
    }
    pub(super) fn refresh_style(&mut self, force: bool) {
        self.visual.contrast.set(theme::high_contrast());
        let stamp = modified(&self.profile);
        let mut resized = false;
        if stamp != self.visual.stamp.get() {
            let Ok(session) = crate::storage::load(&self.profile) else {
                return;
            };
            let percent = session.ui.interface_text_percent;
            self.visual.scheme.set(session.ui.appearance.color_scheme);
            self.visual.stamp.set(stamp);
            resized = self.visual.percent.replace(percent) != percent;
        }
        let palette = resolve(self.visual.scheme.get(), self.owner.is_invalid());
        if !force && self.visual.palette.get() == palette && !resized {
            return;
        }
        self.visual.palette.set(palette);
        if resized {
            self.dpi = self.visual.scaled(unsafe { GetDpiForWindow(self.hwnd) });
            self.font();
        }
        self.apply_theme();
        self.layout(self.hwnd);
    }
    pub(super) fn apply_theme(&self) {
        let p = self.visual.palette.get();
        let dark = p.mode == ThemeMode::Dark;
        self.visual.buttons.appearance(p, self.dpi);
        theme::set_dark_frame(self.hwnd, dark);
        zsdesk_windows::flyout::set_text_percent(self.hwnd, self.visual.percent.get());
        for h in [self.all, self.detail, self.progress_bar] {
            theme::theme_control(h, dark);
        }
        unsafe {
            for table in [self.table, self.board.list] {
                theme::theme_control(table, dark);
                let header = HWND(SendMessageW(table, LVM_GETHEADER, None, None).0 as _);
                theme::theme_control(header, dark);
                for (msg, c) in [
                    (LVM_SETBKCOLOR, rgb(p.content)),
                    (LVM_SETTEXTBKCOLOR, rgb(p.content)),
                    (LVM_SETTEXTCOLOR, composite(p.text, p.content)),
                ] {
                    SendMessageW(table, msg, None, Some(LPARAM(c.0 as isize)));
                }
            }
            if self.board.page == Page::Select {
                category_paint::checks(self.board.list, self.board.any_eligible(), self.dpi, p);
                self.update_panel();
            }
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
    }
    pub(super) fn font(&mut self) {
        let mut lf = LOGFONTW {
            lfHeight: -dip(14, self.dpi),
            ..Default::default()
        };
        let face = wide(&zsdesk_windows::gfx::system_ui_font(None).0);
        let n = face.len().min(lf.lfFaceName.len());
        lf.lfFaceName[..n].copy_from_slice(&face[..n]);
        unsafe {
            let font = CreateFontIndirectW(&lf);
            if font.is_invalid() {
                return;
            }
            lf.lfHeight = -dip(22, self.dpi);
            lf.lfWeight = 600;
            let title = CreateFontIndirectW(&lf);
            for h in [
                self.scope,
                self.status,
                self.notice,
                self.start,
                self.more,
                self.pick,
                self.retry,
                self.stop,
                self.demo,
                self.table,
                self.detail,
                self.location,
                self.other,
                self.recycle,
                self.title,
                self.summary,
                self.subhead,
                self.all,
                self.review,
                self.back,
                self.switch,
                self.rules_button,
                self.early,
                self.board.finish,
                self.board.list,
                self.board.bin,
                self.board.save,
                self.board.filters[0],
                self.board.filters[1],
                self.board.filters[2],
            ] {
                let f = if (h == self.title || h == self.summary) && !title.is_invalid() {
                    title
                } else {
                    font
                };
                SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(0)));
            }
            for f in [self.font, self.heading] {
                if !f.is_invalid() {
                    let _ = DeleteObject(f.into());
                }
            }
            self.font = font;
            self.heading = title;
            for (table, height) in [(self.table, 36), (self.board.list, 46)] {
                let row =
                    ImageList_Create(dip(1, self.dpi), dip(height, self.dpi), ILC_COLOR32, 1, 1);
                if row.0 != 0 {
                    let prev = SendMessageW(
                        table,
                        LVM_SETIMAGELIST,
                        Some(WPARAM(LVSIL_SMALL as usize)),
                        Some(LPARAM(row.0)),
                    );
                    if prev.0 != 0 {
                        let _ = ImageList_Destroy(Some(HIMAGELIST(prev.0)));
                    }
                }
            }
        }
    }
    // Resize once per completed scan, never on filter or selection changes.
    pub(super) fn fit_rows(&self, rows: usize, results: bool) {
        if self.user_sized
            || unsafe { IsZoomed(self.hwnd) }.as_bool()
            || unsafe { IsIconic(self.hwnd) }.as_bool()
        {
            return;
        }
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(self.hwnd, &mut r).is_err() {
                return;
            }
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
                return;
            }
            let area = mi.rcWork;
            let available = area.bottom - area.top - 24;
            if available < 310 {
                return;
            }
            let base = if results { 306 } else { 249 };
            let height = dip(
                (base + 46 * (rows.min(12) as i32)).clamp(448, 858),
                self.dpi,
            )
            .min(available);
            if (height - (r.bottom - r.top)).abs() < 4 {
                return;
            }
            let y = if IsWindowVisible(self.hwnd).as_bool() {
                ((r.top + r.bottom - height) / 2).clamp(area.top + 10, area.bottom - height - 10)
            } else {
                r.top
            };
            let _ = SetWindowPos(
                self.hwnd,
                None,
                r.left,
                y,
                r.right - r.left,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
    pub(super) fn layout(&self, hwnd: HWND) {
        let s = |x| dip(x, self.dpi);
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        let (w, h) = (rect.right, rect.bottom);
        let m = s(22);
        let inner = w - 2 * m;
        let right = w - m;
        let bh = s(34);
        let top = s(18);
        let foot = h - s(54);
        let row = s(44);
        let page = self.board.page;
        let b = &self.board;
        let main = page == Page::Select;
        let inspect = page == Page::Inspect;
        let groups = main || inspect;
        let monthly = inspect && self.mode == Mode::Smart && b.attachments_only();
        let tabs = groups && !monthly;
        let done = page == Page::Done;
        let working = page == Page::Working;
        let scanning = self.job.is_some() && !self.batch;
        let busy = scanning || working;
        let home = !self.results && !busy;
        let detail = matches!(page, Page::Files(_) | Page::Issues);
        let legacy = self.results && page == Page::Off;
        let overview = legacy && self.overview();
        let files = (legacy || detail) && !self.rows.is_empty();
        let empty = legacy && !files;
        let selectable = files && !self.reviewing && self.has_actions() && !busy;
        let volume = self.volume_mode();
        let show_groups = groups && (!main || b.has_page_items());
        let group_note = (main || monthly) && !self.result_message.is_empty();
        let cmd = |control: HWND, show: bool, x: i32, y: i32, cx: i32, cy: i32| unsafe {
            if show || control == self.location || control == self.other {
                let _ = SetWindowPos(
                    control,
                    None,
                    x,
                    y,
                    cx.max(1),
                    cy.max(1),
                    SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW },
                );
            } else {
                visible(control, false);
            }
        };
        let tabs_y = top + row;
        let slot = ((inner - s(146) - s(21)) / 3).min(s(238));
        let slot = slot.max(s(100));
        for (i, button) in b.filters.iter().enumerate() {
            cmd(
                *button,
                tabs,
                m + (i as i32) * (slot + s(6)),
                tabs_y,
                slot,
                bh,
            );
        }
        // Fixed command bar and footer, independently scrollable data area.
        let needs_back = groups || files || empty;
        let title_x = if needs_back { m + s(113) } else { m };
        let tools = if home {
            s(220)
        } else if legacy && (self.reviewing || !self.other_rows.is_empty()) {
            s(298)
        } else if groups || scanning && volume || done || legacy {
            s(225)
        } else {
            0
        };
        cmd(self.back, needs_back, m, top, s(102), bh);
        cmd(
            self.title,
            home || scanning || empty,
            title_x,
            top,
            (right - title_x - tools).max(s(150)),
            bh,
        );
        cmd(
            self.summary,
            groups || done || files || working,
            title_x,
            top,
            (right - title_x - tools).max(s(150)),
            bh,
        );
        cmd(self.rules_button, home, right - s(212), top, s(100), bh);
        cmd(self.more, home, right - s(104), top, s(104), bh);
        cmd(
            self.switch,
            (scanning || main) && self.mode == Mode::Drive,
            right - if scanning { s(104) } else { s(216) },
            top,
            s(104),
            bh,
        );
        cmd(
            self.retry,
            main || monthly || done || legacy,
            right - s(104),
            top,
            s(104),
            bh,
        );
        cmd(
            self.subhead,
            groups || files || working || done,
            m,
            top + row + if tabs { s(44) } else { 0 },
            inner,
            s(24),
        );
        let note_y = if group_note {
            foot - s(30)
        } else if done {
            top + row + s(36)
        } else {
            top + row
        };
        cmd(
            self.notice,
            home || scanning || empty || group_note || done,
            m,
            note_y,
            inner,
            s(24),
        );
        cmd(
            self.scope,
            scanning || empty || home && self.cards.is_empty(),
            m,
            top + row + s(28),
            inner,
            s(24),
        );
        cmd(self.progress_bar, busy, m, top + row + s(68), inner, s(8));
        cmd(
            self.early,
            scanning && volume,
            right - s(263),
            foot,
            s(145),
            bh,
        );
        cmd(self.stop, busy, right - s(110), foot, s(110), bh);
        cmd(self.pick, home || empty, m, foot, s(116), bh);
        cmd(
            self.demo,
            home && demo_path().is_some(),
            m + s(124),
            foot,
            s(108),
            bh,
        );
        cmd(self.start, overview, right - s(120), foot, s(120), bh);
        let list_top = top + row + if tabs { s(74) } else { s(38) };
        let list_end = foot - s(if group_note { 38 } else { 14 });
        cmd(
            b.list,
            home && !self.cards.is_empty() || show_groups,
            m,
            list_top,
            inner,
            list_end - list_top,
        );
        if home || show_groups {
            let usable = (inner - s(18)).max(s(540));
            let cols = if home {
                let q = usable / 4;
                [q, usable - 2 * q - s(210), s(210), q, 0]
            } else if main {
                let first = (usable * 28 / 100).clamp(s(192), s(300));
                [
                    first,
                    s(104),
                    (usable - first - s(320)).max(s(100)),
                    s(106),
                    s(110),
                ]
            } else {
                let first = usable * 32 / 100;
                [first, usable - first - s(206), s(90), s(116), 0]
            };
            for (i, width) in cols.into_iter().enumerate() {
                list::width(b.list, i, width);
            }
        }
        let file_end = foot - s(104);
        cmd(self.table, files, m, list_top, inner, file_end - list_top);
        cmd(self.detail, files, m, file_end + s(10), inner, s(54));
        let selected = if files { self.selection() } else { None };
        cmd(
            self.location,
            selected.is_some_and(|x| x.advice != "不自动清空"),
            m,
            foot - s(38),
            s(148),
            s(32),
        );
        cmd(
            self.other,
            selected.is_some_and(|x| x.review.as_ref().is_some_and(|v| v.other.is_some())),
            m + s(158),
            foot - s(38),
            s(144),
            s(32),
        );
        if files {
            let widths = if detail {
                [(inner - s(424)).max(s(170)), s(276), s(126), 0]
            } else {
                [(inner - s(425)).max(s(170)), s(168), s(104), s(128)]
            };
            for (i, cx) in widths.into_iter().enumerate() {
                list::width(self.table, i, cx);
            }
        }
        let legacy_review = legacy && (self.reviewing || !self.other_rows.is_empty());
        let issues = done && !b.issues.is_empty();
        cmd(
            self.review,
            main && b.any_held() || issues || legacy_review,
            if legacy_review {
                right - s(288)
            } else if main {
                right - s(146)
            } else {
                m
            },
            if legacy_review {
                top
            } else if main {
                tabs_y
            } else {
                foot
            },
            if main { s(146) } else { s(174) },
            bh,
        );
        cmd(
            b.bin,
            done && self.recycled > 0,
            if issues { m + s(182) } else { m },
            foot,
            s(122),
            bh,
        );
        cmd(b.finish, done, right - s(120), foot, s(120), bh);
        let show_all =
            main && b.scope != board::Scope::Cautious && b.recommended_count() > 0 || selectable;
        let all_width = if main { s(124) } else { s(97) };
        cmd(self.all, show_all, m, foot, all_width, bh);
        cmd(
            b.save,
            detail && selectable,
            right - s(243),
            foot,
            s(113),
            bh,
        );
        cmd(
            self.recycle,
            main || selectable,
            right - s(122),
            foot,
            s(122),
            bh,
        );
        let status_x = if show_all { m + all_width + s(5) } else { m };
        let reserve = if detail && selectable {
            s(251)
        } else if main || selectable || working || overview {
            s(130)
        } else {
            0
        };
        cmd(
            self.status,
            groups || files || working || done,
            status_x,
            if done { top + row + s(74) } else { foot + s(6) },
            right - status_x - reserve,
            s(24),
        );
        let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
    }
}
