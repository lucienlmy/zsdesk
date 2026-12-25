//! Opt-in storage review. Only checked, revalidated copies can go to the system recycle bin.
#[path = "space_audit/categories.rs"]
mod board;
#[path = "space_audit/category_paint.rs"]
mod category_paint;
#[path = "space_audit/drive_controls.rs"]
mod controls;
#[path = "space_audit/decision.rs"]
mod decision;
#[path = "space_audit/flow.rs"]
mod flow;
#[path = "space_audit/scan.rs"]
mod scan;
#[path = "space_audit/view.rs"]
mod view;
use board::Page;
use controls::{preferred, EARLY, FIRST, LAST, RULES, SWITCH};
pub(super) fn drive_root(p: &Path) -> bool {
    scan::drive::summary_root(p)
}
use super::pane_input;
use crate::report_list as list;
use anyhow::{ensure, Context, Result};
pub(crate) use flow::standalone;
use flow::{BACK, REVIEW};
use scan::{Action, Event, Item, Mode};
use std::{
    cell::RefCell,
    mem::size_of,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{DeleteObject, InvalidateRect, HFONT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::EnableWindow,
            WindowsAndMessaging::*,
        },
    },
};
use zsdesk_core::i18n::text as tr;
const CLASS: PCWSTR = w!("ZSDesk.DeveloperSpace");
const PRESETS: usize = 101;
const CURRENT: usize = 102;
const STOP: usize = 103;
const APPLICATIONS: usize = 108;
const DUPLICATES: usize = 109;
const ZIP: usize = 110;
const VERSIONS: usize = 111;
const PICK: usize = 112;
const LOCATION: usize = 113;
const OTHER: usize = 114;
const RECYCLE: usize = 115;
const DEMO: usize = 116;
const START: usize = 120;
const MORE: usize = 121;
const RETRY: usize = 122;
const ALL: usize = 123;
const TITLE: usize = 124;
const SUMMARY: usize = 125;

const TIMER: usize = 77;
fn eligible(x: &Item) -> bool {
    x.review.as_ref().is_some_and(|v| v.action.is_some())
}
fn scan_name(mode: Mode) -> &'static str {
    tr(match mode {
        Mode::Drive => "磁盘清理",
        Mode::Example => "体验样例",
        Mode::Smart => "综合扫描",
        Mode::Zip => "ZIP 解压对照",
        Mode::Versions => "多版本文件",
        Mode::Duplicates => "大文件查重",
        Mode::Current => "目录占用",
        Mode::Development => "开发环境",
        Mode::Applications => "系统与应用",
    })
}
fn scan_folder(mode: Mode) -> bool {
    !matches!(mode, Mode::Applications | Mode::Development)
}
fn visible(h: HWND, yes: bool) {
    let _ = unsafe { ShowWindow(h, if yes { SW_SHOWNA } else { SW_HIDE }) };
}

// Native controls synchronously request their colours while a layout or a command
// already borrows State. Keep the palette accessible without re-borrowing it.
struct WindowData {
    visual: Rc<view::Appearance>,
    state: RefCell<State>,
}
impl std::ops::Deref for WindowData {
    type Target = RefCell<State>;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
type Ticket = Rc<WindowData>;
type Update = std::result::Result<Event, String>;
struct Job {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Update>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
struct State {
    board: board::Board,
    last_visible: Option<usize>,
    user_sized: bool,
    owner: HWND,
    identity: pane_input::Identity,
    profile: PathBuf,
    folder: Option<PathBuf>,
    previous_folder: Option<PathBuf>,
    current_disk: Option<scan::drive::Disk>,
    before_free: Option<u64>,
    visual: Rc<view::Appearance>,
    cards: Vec<scan::drive::Disk>,
    switch: HWND,
    rules_button: HWND,
    early: HWND,
    hwnd: HWND,
    start: HWND,
    more: HWND,
    retry: HWND,
    title: HWND,
    summary: HWND,
    subhead: HWND,
    progress_bar: HWND,
    all: HWND,
    pick: HWND,
    location: HWND,
    other: HWND,
    recycle: HWND,
    demo: HWND,
    scope: HWND,
    batch: bool,
    recycled: usize,
    failed: usize,
    results: bool,
    reviewing: bool,
    review: HWND,
    back: HWND,
    other_rows: Vec<Item>,
    saved_checks: std::collections::HashSet<PathBuf>,
    saved_index: usize,
    result_message: String,
    heading: HFONT,
    stage: Mode,
    stop: HWND,
    notice: HWND,
    table: HWND,
    status: HWND,
    detail: HWND,
    job: Option<Job>,
    rows: Vec<Item>,
    progress: usize,
    mode: Mode,
    dpi: u32,
    font: HFONT,
}
impl Drop for State {
    fn drop(&mut self) {
        for f in [self.font, self.heading] {
            if !f.is_invalid() {
                let _ = unsafe { DeleteObject(f.into()) };
            }
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn set(h: HWND, s: &str) {
    let _ = unsafe { SetWindowTextW(h, PCWSTR(wide(s).as_ptr())) };
}
fn size(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 || unit == "TiB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{value:.2} {unit}")
            };
        }
        value /= 1024.0;
    }
    unreachable!()
}
fn demo_path() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.parent()?.join("体验样例");
    path.is_dir().then_some(path)
}
fn dip(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}
impl State {
    fn scan_stage(&mut self, stage: Mode) {
        self.stage = stage;
        self.progress = 0;
        let title = if self.volume_mode() {
            let tag = if self.mode == Mode::Example {
                "体验样例".to_owned()
            } else {
                self.folder
                    .as_ref()
                    .map(|p| format!("{} 盘", &p.to_string_lossy()[..1]))
                    .unwrap_or_default()
            };
            format!("{tag}  ·  {}", scan_name(stage))
        } else if self.mode == Mode::Smart {
            let n = match stage {
                Mode::Zip => 1,
                Mode::Versions => 2,
                _ => 3,
            };
            format!("{n} / 3    {}", scan_name(stage))
        } else {
            scan_name(stage).to_string()
        };
        set(self.title, &title);
        set(self.notice, tr("正在检查文件…"));
    }
    fn visible_index(&self) -> Option<usize> {
        let i = list::selected(self.table)?;
        let mut r = RECT::default();
        r.left = 0;
        let mut client = RECT::default();
        unsafe {
            if SendMessageW(
                self.table,
                LVM_GETITEMRECT,
                Some(WPARAM(i)),
                Some(LPARAM(&mut r as *mut _ as isize)),
            )
            .0 == 0
                || GetClientRect(self.table, &mut client).is_err()
                || r.bottom <= 0
                || r.top >= client.bottom
            {
                return None;
            }
            let header = HWND(SendMessageW(self.table, LVM_GETHEADER, None, None).0 as *mut _);
            let mut hr = RECT::default();
            if !header.is_invalid()
                && GetWindowRect(header, &mut hr).is_ok()
                && r.bottom <= hr.bottom - hr.top
            {
                return None;
            }
        }
        Some(i)
    }
    fn selection(&self) -> Option<&Item> {
        self.visible_index().and_then(|i| self.rows.get(i))
    }
    fn toggle(&self) {
        let busy = self.job.is_some();
        unsafe {
            for h in [
                self.start,
                self.pick,
                self.more,
                self.retry,
                self.demo,
                self.all,
                self.review,
                self.back,
            ] {
                let _ = EnableWindow(h, !busy);
            }
            let _ = EnableWindow(self.switch, !self.batch);
            let _ = EnableWindow(self.early, busy && !self.batch && !self.rows.is_empty());
            let _ = EnableWindow(self.stop, busy);
            SendMessageW(
                self.progress_bar,
                PBM_SETMARQUEE,
                Some(WPARAM(usize::from(busy))),
                Some(LPARAM(28)),
            );
        }
        self.layout(self.hwnd);
        if self.board.page == Page::Select {
            unsafe {
                let _ = EnableWindow(self.all, self.board.recommended_count() != 0);
            }
        }
        self.actions();
    }
    fn checked(&self, i: usize) -> bool {
        (unsafe {
            SendMessageW(
                self.table,
                LVM_GETITEMSTATE,
                Some(WPARAM(i)),
                Some(LPARAM(0xf000)),
            )
        }
        .0 & 0xf000)
            == 0x2000
    }
    fn choices(&self) -> Vec<(Action, u64)> {
        // A detail-page command may only recycle the displayed, checked
        // members. Other groups, including pre-selected defaults, stay out.
        if let Page::Files(index) = self.board.page {
            if self.reviewing {
                return Vec::new();
            }
            let selected = self
                .rows
                .iter()
                .enumerate()
                .filter(|(i, row)| eligible(row) && self.checked(*i))
                .map(|(_, row)| row.path.clone())
                .collect();
            return self.board.actions_for(Some(index), &selected);
        }
        if self.board.page != Page::Off {
            return self.board.choices();
        }
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let a = r.review.as_ref()?.action.as_ref()?;
                self.checked(i).then(|| (a.clone(), r.bytes))
            })
            .collect()
    }
    fn actions(&self) {
        if self.board.panel() {
            return;
        }
        if matches!(self.board.page, Page::Files(_) | Page::Issues) {
            self.detail_actions();
            return;
        }
        if !self.results {
            return;
        }
        let selected = self.selection();
        self.location_caption(selected);
        let other = selected
            .and_then(|x| x.review.as_ref()?.other.as_ref())
            .is_some();
        visible(self.other, other && !self.batch);
        visible(self.location, selected.is_some() && !self.batch);
        if self.job.is_some() {
            return;
        }
        let choices = self.choices();
        let possible = self
            .rows
            .iter()
            .filter(|x| {
                if self.volume_mode() {
                    preferred(x)
                } else {
                    eligible(x)
                }
            })
            .count();
        let checked = self
            .rows
            .iter()
            .enumerate()
            .filter(|(i, x)| {
                self.checked(*i)
                    && if self.volume_mode() {
                        preferred(x)
                    } else {
                        eligible(x)
                    }
            })
            .count();
        let n: usize = choices.iter().map(|(a, _)| a.units()).sum();
        unsafe {
            let _ = EnableWindow(self.recycle, n != 0);
            SendMessageW(
                self.all,
                BM_SETCHECK,
                Some(WPARAM(if checked > 0 && checked == possible {
                    1
                } else if checked > 0 {
                    2
                } else {
                    0
                })),
                None,
            );
        }
        if self.has_actions() {
            set(
                self.status,
                &if n == 0 {
                    tr("请选择要清理的文件").to_owned()
                } else {
                    format!(
                        "{} {}  ·  {}",
                        tr("已选"),
                        n,
                        size(choices.iter().map(|x| x.1).sum())
                    )
                },
            );
        }
        set(
            self.recycle,
            &if self.volume_mode() {
                if n == 0 {
                    "一键清理".to_owned()
                } else {
                    format!("一键清理  ({n})")
                }
            } else if n == 0 {
                tr("移入回收站").to_owned()
            } else {
                format!("{}  ({n})", tr("移入回收站"))
            },
        );
    }
    fn select_candidates(&mut self) {
        if self.board.page == Page::Select && self.job.is_none() {
            self.board.toggle_all();
            self.update_panel();
            return;
        }
        if self.board.panel() || self.reviewing {
            return;
        }
        if self.job.is_some() || !self.results {
            return;
        }
        let enable = self
            .rows
            .iter()
            .enumerate()
            .any(|(i, x)| eligible(x) && !self.checked(i));
        unsafe {
            SendMessageW(self.table, WM_SETREDRAW, Some(WPARAM(0)), None);
        }
        for (i, row) in self.rows.iter().enumerate() {
            if eligible(row) {
                self.set_checkbox(i, if enable { 0x2000 } else { 0x1000 });
            }
        }
        unsafe {
            SendMessageW(self.table, WM_SETREDRAW, Some(WPARAM(1)), None);
            let _ = InvalidateRect(Some(self.table), None, true);
        }
        self.actions();
    }
    fn set_checkbox(&self, i: usize, value: u32) {
        let item = LVITEMW {
            stateMask: LIST_VIEW_ITEM_STATE_FLAGS(0xf000),
            state: LIST_VIEW_ITEM_STATE_FLAGS(value),
            ..Default::default()
        };
        unsafe {
            SendMessageW(
                self.table,
                LVM_SETITEMSTATE,
                Some(WPARAM(i)),
                Some(LPARAM((&item as *const LVITEMW) as isize)),
            );
        }
    }
    fn checkbox(&self, i: usize) {
        self.set_checkbox(i, if eligible(&self.rows[i]) { 0x1000 } else { 0 });
    }
    fn selection_changed(&self) {
        self.show_row_detail();
        self.actions();
    }
    // Scrolling changes the visible detail, never the checked set. Counting
    // every checkbox here made dragging the thumb O(rows) per message.
    fn show_row_detail(&self) {
        if self.board.panel() {
            return;
        }
        let Some(row) = self.selection() else {
            set(self.detail, "");
            return;
        };
        let message = if let Some(r) = &row.review {
            if eligible(row) {
                if let Some(other) = &r.other {
                    let label = if row
                        .path
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("zip"))
                    {
                        tr("解压文件")
                    } else {
                        tr("保留文件")
                    };
                    format!(
                        "{}    {}\r\n{}    {}",
                        tr("候选文件"),
                        row.path.display(),
                        label,
                        other.display()
                    )
                } else {
                    format!("{}\r\n{}", row.path.display(), r.detail)
                }
            } else {
                format!("{}\r\n{}", row.path.display(), r.detail)
            }
        } else {
            format!(
                "{}  {}\r\n{}  {}",
                tr("所在位置"),
                row.path.display(),
                tr("定位文件"),
                row.sample.display()
            )
        };
        set(self.detail, &message);
    }
    fn location_caption(&self, row: Option<&Item>) {
        set(self.location, if row.is_some_and(Item::windows_cleanup) {
            "打开磁盘清理"
        } else { "打开所在位置" });
    }
    fn sync_visible_detail(&mut self){
        let current=self.visible_index();
        if current==self.last_visible{return;}
        self.last_visible=current;
        self.show_row_detail();
        let selected=current.and_then(|i|self.rows.get(i));
        self.location_caption(selected);
        let detail=matches!(self.board.page,Page::Files(_)|Page::Issues);
        let can_locate=detail||!self.batch;
        visible(self.location,can_locate&&selected.is_some_and(|row|!detail||row.advice!="不自动清空"));
        visible(self.other,can_locate&&selected.is_some_and(|row|row.review.as_ref().is_some_and(|r|r.other.is_some())));
    }
    fn change_folder(&mut self, p: PathBuf) {
        if self.job.is_some() {
            return;
        }
        if drive_root(&p) {
            self.folder = Some(p);
            self.launch(Mode::Drive);
            return;
        }
        self.previous_folder = Some(p.clone());
        self.folder = Some(p);
        self.launch(Mode::Smart);
    }
    fn launch(&mut self, mode: Mode) {
        if self.job.is_some() {
            return;
        }
        if scan_folder(mode) && self.folder.is_none() {
            if let Some(p) =
                zsdesk_windows::desktop::pick_folder(self.hwnd, tr("选择文件夹，选好后开始扫描"))
            {
                self.folder = Some(p);
            } else {
                return;
            }
        }
        let mode = if mode == Mode::Smart && self.folder.as_deref().is_some_and(drive_root) {
            Mode::Drive
        } else {
            mode
        };
        if let Err(e) = self.begin(mode) {
            self.home(Some(&e.to_string()));
        }
    }
    fn start_command(&mut self, id: usize) {
        let mode = match id {
            PRESETS => Mode::Development,
            CURRENT => Mode::Current,
            APPLICATIONS => Mode::Applications,
            ZIP => Mode::Zip,
            VERSIONS => Mode::Versions,
            DUPLICATES => Mode::Duplicates,
            RETRY => self.mode,
            _ => Mode::Smart,
        };
        self.launch(mode);
    }
    fn request_recycle(&mut self, hwnd: HWND) -> Result<()> {
        if self.job.is_some() {
            return Ok(());
        }
        let selected = self.choices();
        if selected.is_empty() {
            return Ok(());
        }
        let files: usize = selected.iter().map(|(a, _)| a.units()).sum();
        let disk = self
            .current_disk
            .clone()
            .or_else(|| self.folder.as_deref().and_then(scan::drive::token));
        if let Some(d) = &disk {
            ensure!(d.valid(), "磁盘已变化，请重新选择");
        }
        let folders = selected.iter().filter(|(a, _)| a.directory()).count();
        let mut prompt = format!("确认将 {} 个文件", files.saturating_sub(folders));
        if folders > 0 {
            prompt = if files == folders {
                String::from("确认将")
            } else {
                format!("{prompt}和")
            };
            prompt.push_str(&format!(" {} 个完整缓存目录", folders));
        }
        prompt.push_str(&format!(
            "移入回收站？\r\n合计 {}\r\n",
            size(selected.iter().map(|x| x.1).sum())
        ));
        if let Page::Files(i) = self.board.page {
            prompt.push_str(&format!(
                "仅处理“{}”中勾选的项目，其他类别不参与。\r\n",
                self.board.group_name(i)
            ));
        }
        if self.board.page == Page::Select && self.board.scope != board::Scope::All {
            prompt.push_str("仅处理本页勾选项，其他页面不会加入本次清理。\r\n");
        }
        let manual: usize = selected
            .iter()
            .filter(|(a, _)| !a.suggested())
            .map(|(a, _)| a.units())
            .sum();
        if manual > 0 {
            prompt.push_str(&format!("\r\n其中有 {manual} 项属于谨慎清理。\r\n"));
            let mut warnings = std::collections::BTreeSet::new();
            for warning in selected.iter().filter_map(|(a, _)| a.caution()) {
                if warnings.insert(warning) {
                    prompt.push_str(&format!("• {warning}\r\n"));
                }
            }
        }
        let mut preview: Vec<_> = selected.iter().collect();
        preview.sort_by_key(|(a, _)| a.suggested());
        for (i, (a, bytes)) in preview.into_iter().take(6).enumerate() {
            let unit = if a.directory() {
                "完整目录".into()
            } else {
                format!("{} 个文件", a.units())
            };
            prompt.push_str(&format!(
                "\r\n{}. {}  ·  {}  ·  {}",
                i + 1,
                a.path().display(),
                unit,
                size(*bytes)
            ));
        }
        if selected.len() > 6 {
            prompt.push_str(&format!("\r\n另有 {} 项", selected.len() - 6));
        }
        prompt.push_str("\r\n\r\n回收前再次核对。文件变化或占用时跳过，不会永久删除或清空回收站。");
        if !self.decision(
            if manual > 0 {
                "确认谨慎清理"
            } else {
                "确认清理"
            },
            &prompt,
            true,
        )? || !unsafe { IsWindow(Some(hwnd)) }.as_bool()
        {
            return Ok(());
        }
        if let Some(d) = &disk {
            self.before_free = Some(
                scan::drive::disk(&d.root)
                    .filter(|current| d.same(current))
                    .context("磁盘已变化，请重新扫描")?
                    .free,
            );
        }
        self.current_disk = disk.clone();
        let profile = self.profile.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let (tx, rx) = mpsc::sync_channel(32);
        thread::Builder::new()
            .name("zsdesk-recycle-reviewed".into())
            .spawn(move || {
                for (a, _) in selected {
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let path = a.path().to_owned();
                    let (ok, skipped, reason, bytes) = if disk.as_ref().is_some_and(|d| !d.valid())
                    {
                        (0, a.units(), Some("磁盘已更换，已取消此项".to_string()), 0)
                    } else {
                        scan::apply_choice(&profile, &a, &stopped, |ok, skip| {
                            let _ = tx.try_send(Ok(Event::RecycleProgress(ok, skip)));
                        })
                    };
                    let e = Event::Settled(path, ok, skipped, reason, bytes);
                    if tx.send(Ok(e)).is_err() {
                        return;
                    }
                }
                let _ = tx.send(Ok(Event::BatchDone));
            })?;
        self.batch = true;
        self.board.page = Page::Working;
        self.board.requested = files;
        self.board.moved = 0;
        self.board.issues.clear();
        self.board.stopped = false;
        set(self.stop, tr("停止回收"));
        self.recycled = 0;
        self.failed = 0;
        self.job = Some(Job { cancel, rx });
        self.update_panel();
        self.toggle();
        Ok(())
    }
    fn begin(&mut self, mode: Mode) -> Result<()> {
        if self.job.is_some() {
            return Ok(());
        }
        let folder = if scan_folder(mode) {
            let Some(p) = self.folder.clone() else {
                return Ok(());
            };
            Some(p)
        } else {
            None
        };
        self.current_disk = match mode {
            Mode::Drive => Some(
                scan::drive::disk(folder.as_deref().context("缺少盘符")?)
                    .context("请选择有效的本地固定磁盘")?,
            ),
            Mode::Example => Some(
                scan::drive::token(folder.as_deref().context("样例不可用")?)
                    .context("无法核实样例所在卷")?,
            ),
            _ => None,
        };
        self.before_free = None;
        self.board.reset();
        let profile = self.profile.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let (tx, rx) = mpsc::sync_channel(64);
        thread::Builder::new()
            .name("zsdesk-space-audit".into())
            .spawn(move || {
                if let Err(e) = scan::scan(&profile, folder.as_deref(), mode, &stopped, |event| {
                    tx.send(Ok(event)).is_ok()
                }) {
                    let _ = tx.send(Err(format!("{e:#}")));
                }
            })?;
        self.batch = false;
        set(self.stop, tr("停止扫描"));
        self.results = false;
        self.job = Some(Job { cancel, rx });
        self.rows.clear();
        self.reviewing = false;
        self.saved_checks.clear();
        self.other_rows.clear();
        self.result_message.clear();
        self.mode = mode;
        set(self.switch, "切换磁盘");
        self.recycled = 0;
        self.failed = 0;
        list::clear(self.table);
        self.restore_headers();
        self.scan_stage(if mode == Mode::Smart { Mode::Zip } else { mode });
        set(
            self.scope,
            &if scan_folder(mode) {
                self.folder
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            } else {
                scan_name(mode).to_owned()
            },
        );
        self.toggle();
        Ok(())
    }
    fn draw_row(&self, index: usize) {
        let r = &self.rows[index];
        list::cell(
            self.table,
            index,
            0,
            &if r
                .review
                .as_ref()
                .and_then(|v| v.action.as_ref())
                .is_some_and(Action::directory)
            {
                let mut parent = r.path.parent().unwrap_or(&r.path);
                if parent
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("_cacache"))
                {
                    parent = parent.parent().unwrap_or(parent);
                }
                if parent
                    .file_name()
                    .is_some_and(|x| x.eq_ignore_ascii_case("target"))
                {
                    parent = parent.parent().unwrap_or(parent);
                }
                if parent
                    .file_name()
                    .is_some_and(|x| x.to_string_lossy().starts_with("rust-1."))
                {
                    parent = parent.parent().unwrap_or(parent);
                }
                format!(
                    "{}  /  {}",
                    parent.file_name().unwrap_or_default().to_string_lossy(),
                    r.path.file_name().unwrap_or_default().to_string_lossy()
                )
            } else if r.windows_cleanup() {
                r.kind.clone()
            } else if (eligible(r) || r.is_attachment()) && matches!(self.board.page, Page::Files(_)) {
                r.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            } else if self.volume_mode()
                && (preferred(r) || r.sample != r.path || r.advice == "不自动清空")
            {
                controls::row_name(r)
            } else {
                r.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            },
        );
        let reason = if r
            .review
            .as_ref()
            .and_then(|r| r.action.as_ref())
            .is_some_and(Action::directory)
        {
            "整组回收，下次需重新下载或构建"
        } else if preferred(r) {
            tr("已过期，确认后回收")
        } else if eligible(r) {
            if r.review
                .as_ref()
                .and_then(|r| r.action.as_ref())
                .is_some_and(Action::maintenance)
            {
                r.advice
            } else if r.kind.starts_with(tr("版本组")) {
                tr("与保留版本内容一致")
            } else if r.kind.starts_with(tr("重复组")) {
                tr("与保留文件内容相同")
            } else {
                tr("已完整解压，内容一致")
            }
        } else {
            tr(r.advice)
        };
        list::cell(
            self.table,
            index,
            1,
            if self.board.page == Page::Issues {
                "未能回收"
            } else {
                reason
            },
        );
        if r.windows_cleanup() && r.bytes == 0 {
            list::cell(self.table, index, 2, "由系统评估");
        } else if self.board.page == Page::Issues {
            list::cell(self.table, index, 2, "—");
        } else {
            list::cell(self.table, index, 2, &size(r.bytes));
        }
        list::cell(
            self.table,
            index,
            3,
            if self.volume_mode() {
                if preferred(r) {
                    "推荐清理"
                } else if eligible(r) {
                    "谨慎清理"
                } else if r.advice.contains("保留") || self.reviewing {
                    "强制保护"
                } else {
                    "仅查看"
                }
            } else {
                &r.kind
            },
        );
        self.checkbox(index);
    }
    fn poll(&mut self) {
        let mut changed = false;
        for _ in 0..96 {
            let Some(job) = &self.job else { return };
            match job.rx.try_recv() {
                Ok(Ok(Event::RecycleProgress(ok, skip))) => {
                    set(
                        self.status,
                        &format!(
                            "已处理 {} / {} 项，跳过 {}",
                            self.recycled + self.failed + ok + skip,
                            self.board.requested,
                            self.failed + skip
                        ),
                    );
                    continue;
                }
                Ok(Ok(Event::Settled(p, ok, skip, reason, bytes))) => {
                    self.recycled += ok;
                    self.failed += skip;
                    self.board.moved = self.board.moved.saturating_add(bytes);
                    if skip > 0 {
                        self.board.issues.push(Item {
                            path: p.clone(),
                            sample: p,
                            kind: "未回收".into(),
                            advice: "已跳过，请复查",
                            bytes: 0,
                            count: skip as u64,
                            days: 0,
                            review: Some(scan::skipped_detail(format!(
                                "跳过 {skip} 项  ·  {}",
                                reason.unwrap_or_else(|| "请重新核对文件".into())
                            ))),
                        });
                    }
                    self.update_panel();
                    continue;
                }
                Ok(Ok(Event::BatchDone)) => {
                    let cancelled = job.cancel.load(Ordering::Acquire);
                    self.board.stopped = cancelled;
                    let msg = format!(
                        "{} {}   ·   {} {}   {}",
                        tr("已移入回收站"),
                        self.recycled,
                        tr("已跳过"),
                        self.failed,
                        if cancelled {
                            tr("已停止后续操作")
                        } else {
                            tr("可在 Windows 回收站还原")
                        }
                    );
                    self.finish(&msg);
                    return;
                }
                Ok(Ok(Event::Stage(mode))) => self.scan_stage(mode),
                Ok(Ok(Event::Progress(n))) => self.progress = n,
                Ok(Ok(Event::Hit(row))) => {
                    self.rows.push(row);
                    if self.volume_mode() {
                        let _ = unsafe { EnableWindow(self.early, true) };
                    }
                }
                Ok(Ok(Event::Done(stats))) => {
                    if self.volume_mode() {
                        if self.current_disk.as_ref().is_none_or(|d| !d.valid()) {
                            self.home(Some("磁盘已更换，请重新选择。"));
                            return;
                        }
                        let msg = if stats.limited {
                            format!("已达扫描上限，跳过 {} 处", stats.skipped)
                        } else if stats.skipped > 0 {
                            format!("跳过 {} 处", stats.skipped)
                        } else {
                            String::new()
                        };
                        self.finish(&msg);
                        return;
                    }
                    let msg = if stats.limited {
                        tr("（已到扫描上限）").to_owned()
                    } else if stats.skipped > 0 {
                        if self.rows.is_empty() {
                            tr("有部分位置受保护或无法访问。").to_owned()
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    self.finish(&msg);
                    return;
                }
                Ok(Err(error)) => {
                    self.home(Some(&error));
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.batch {
                        self.board.stopped = true;
                        self.finish(tr("回收中断，请重新扫描"));
                    } else {
                        self.home(Some(tr("扫描意外中断，结果不完整")));
                    }
                    return;
                }
            }
            changed = true;
        }
        if changed {
            let stage = if matches!(self.stage, Mode::Duplicates | Mode::Zip) {
                tr("正在校验文件")
            } else {
                tr("正在扫描目录")
            };
            if self.progress > 0 {
                set(
                    self.notice,
                    &format!(
                        "{} {}    ·    已发现 {} 项    ·    {}",
                        stage,
                        self.progress,
                        self.rows.len(),
                        tr("可随时停止")
                    ),
                );
            }
        }
    }
    fn open(&self, index: usize, other: bool) {
        if self.batch {
            return;
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        if row.windows_cleanup() {
            self.open_disk_cleanup();
            return;
        }
        if row.advice == "不自动清空" {
            set(
                self.status,
                "请打开 Windows 回收站，按原始位置核对本盘项目。",
            );
            return;
        }
        let target = if other {
            let Some(p) = row.review.as_ref().and_then(|x| x.other.as_ref()) else {
                return;
            };
            p
        } else {
            &row.sample
        };
        if self.owner.0.is_null() {
            let result = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--select")
                    .arg(target)
                    .spawn()
            });
            if let Err(e) = result {
                set(self.detail, &e.to_string());
            }
            return;
        }
        if !pane_input::identity(self.owner, self.identity.source).is_some_and(|current| {
            pane_input::post(
                self.owner,
                current,
                pane_input::Intent::RevealStorage(target.clone()),
            )
        }) {
            set(self.detail, tr("原标签页已变化，请重新打开空间清理窗口"));
        }
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ticket;
    if msg == WM_NCDESTROY && !ptr.is_null() {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
    } else if !ptr.is_null() {
        // Keep state alive through synchronous control notifications and window destruction.
        let ticket = unsafe { (*ptr).clone() };
        if let Some(result) = ticket.visual.paint(hwnd, msg, wp, lp) {
            return result;
        }
        let Ok(mut state) = ticket.try_borrow_mut() else {
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        };
        match msg {
            WM_THEMECHANGED | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_ACTIVATEAPP => {
                if msg != WM_ACTIVATEAPP || wp.0 != 0 {
                    state.refresh_style(msg != WM_ACTIVATEAPP);
                }
            }
            WM_TIMER if wp.0 == TIMER => {
                state.check_profile();
                state.poll();
                if state.job.is_some() {
                    unsafe {
                        let _ = InvalidateRect(Some(state.progress_bar), None, false);
                    }
                }
                if state.results && !state.board.panel() && state.job.is_none() {
                    state.sync_visible_detail();
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                state.layout(hwnd);
                return LRESULT(0);
            }
            WM_SIZING => {
                state.user_sized = true;
            }
            WM_GETMINMAXINFO if lp.0 != 0 => {
                let data = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                data.ptMinTrackSize.x = dip(690, state.dpi);
                data.ptMinTrackSize.y = dip(418, state.dpi);
                return LRESULT(0);
            }
            WM_DPICHANGED if lp.0 != 0 => {
                let rect = unsafe { *(lp.0 as *const RECT) };
                state.dpi = state.visual.scaled((wp.0 & 0xffff) as u32);
                state.font();
                state.apply_theme();
                let _ = unsafe {
                    MoveWindow(
                        hwnd,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        true,
                    )
                };
                state.layout(hwnd);
                return LRESULT(0);
            }
            WM_COMMAND if wp.0 >> 16 == 0 => {
                match wp.0 & 0xffff {
                    id @ (board::TAB_ALL | board::TAB_AUTO | board::TAB_MANUAL) => {
                        state.switch_scope(id)
                    }
                    board::SAVE
                        if matches!(state.board.page, Page::Files(_)) && state.job.is_none() =>
                    {
                        state.board_back()
                    }
                    board::FINISH if state.job.is_none() => state.home(None),
                    board::BIN if state.board.page == Page::Done && state.recycled > 0 => {
                        if let Err(e) = std::env::current_exe().and_then(|exe| {
                            std::process::Command::new(exe)
                                .args(["--new-window", "shell:RecycleBinFolder"])
                                .spawn()
                        }) {
                            set(state.status, &e.to_string());
                        }
                    }
                    FIRST..=LAST if !state.batch => state.switch_drive(wp.0 & 0xffff),
                    SWITCH if !state.batch => state.choose_drive(),
                    RULES => {
                        let on=scan::extended_apps(&state.profile);
                        let items=vec![
                            zsdesk_ui::menus::entry(tr("扩展应用缓存和旧日志"),"extra",state.job.is_none()&&!state.batch,on),
                            zsdesk_ui::menus::entry(tr("Windows 磁盘清理（旧驱动、Windows.old）…"),"windows",state.job.is_none()&&!state.batch,false),
                            zsdesk_ui::menus::item(tr("查看清理规则…"),"help")
                        ];
                        let mut rect=RECT::default();
                        let _=unsafe{GetWindowRect(state.rules_button,&mut rect)};
                        let anchor=crate::flyout_menu::MenuAnchor::Below(crate::flyout_menu::MenuBounds::new(rect.left,rect.top,rect.right,rect.bottom));
                        match crate::flyout_menu::show(hwnd,&zsdesk_ui::menus::menu(items),anchor,state.visual.palette.get().mode==zsdesk_ui::theme::Mode::Dark).as_deref(){
                            Some("extra") if state.job.is_none()&&!state.batch=>{
                                let path=state.profile.with_file_name("cleanup-extended-apps.json");
                                match crate::storage::write_atomic(&path,if on{b"false"}else{b"true"}){
                                    Ok(())=>set(state.notice,tr("规则已更新，重新扫描后生效")),
                                    Err(e)=>set(state.notice,&e.to_string()),
                                }
                            }
                            Some("windows") if state.job.is_none() && !state.batch => state.open_disk_cleanup(),
                            Some("help")=>if let Err(e)=state.decision("清理规则",controls::RULE_TEXT,false){set(state.notice,&e.to_string());},
                            _=>{}
                        }
                    }
                    EARLY
                        if state.volume_mode()
                            && !state.batch
                            && state.job.is_some()
                            && !state.rows.is_empty() =>
                    {
                        state.finish("已提前停止，只显示已完成项目");
                    }
                    PICK if state.job.is_none() => {
                        let folder = zsdesk_windows::desktop::pick_folder(
                            hwnd,
                            tr("选择文件夹，选好后开始扫描"),
                        );
                        if let Some(p) = folder {
                            state.change_folder(p);
                        }
                    }
                    DEMO if state.job.is_none() => {
                        if let Some(p) = demo_path() {
                            state.folder = Some(p);
                            state.launch(Mode::Example);
                        }
                    }
                    RECYCLE => {
                        if let Err(e) = state.request_recycle(hwnd) {
                            set(state.status, &e.to_string());
                        }
                    }
                    id @ (LOCATION | OTHER) => {
                        if let Some(i) = state.visible_index() {
                            state.open(i, id == OTHER);
                        }
                    }
                    ALL => state.select_candidates(),
                    BACK => state.back(),
                    REVIEW => state.page_changed(),
                    MORE if state.job.is_none() => {
                        if let Some(id) = view::menu(hwnd, state.more, state.folder.is_some()) {
                            state.start_command(id);
                        }
                    }
                    START if state.results && state.overview() => state.home(None),
                    id @ (START | RETRY | PRESETS | CURRENT | APPLICATIONS | DUPLICATES | ZIP
                    | VERSIONS) => state.start_command(id),
                    STOP if state.batch => {
                        if let Some(job) = &state.job {
                            job.cancel.store(true, Ordering::Release);
                        }
                        set(state.status, tr("正在停止后续操作…"));
                    }
                    STOP if state.job.is_some() => {
                        state.home(Some(tr("扫描已停止，文件未改动。可重新扫描或更换文件夹。")))
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_NOTIFY if lp.0 != 0 => {
                let head = unsafe { &*(lp.0 as *const NMHDR) };
                if head.hwndFrom == state.board.list {
                    return state.board_notify(head.code, lp);
                }
                if head.hwndFrom == state.table {
                    match head.code {
                        LVN_ITEMCHANGING => {
                            let change = unsafe { &*(lp.0 as *const NMLISTVIEW) };
                            if change.uOldState & 0xf000 != change.uNewState & 0xf000
                                && change.uNewState & 0xf000 == 0x2000
                                && (state.job.is_some()
                                    || !state.rows.get(change.iItem as usize).is_some_and(|r| {
                                        r.review.as_ref().is_some_and(|r| r.action.is_some())
                                    }))
                            {
                                return LRESULT(1);
                            }
                        }
                        LVN_ENDSCROLL => state.sync_visible_detail(),
                        LVN_ITEMCHANGED => {
                            let change=unsafe{&*(lp.0 as *const NMLISTVIEW)};
                            if change.uOldState&0xf000 != change.uNewState&0xf000 {
                                state.selection_changed();
                            }else if (change.uOldState^change.uNewState)&LVIS_SELECTED.0!=0{
                                state.sync_visible_detail();
                            }
                        }
                        NM_DBLCLK => {
                            let i = unsafe { (*(lp.0 as *const NMITEMACTIVATE)).iItem };
                            if i >= 0 {
                                state.open(i as usize, false);
                            }
                        }
                        LVN_KEYDOWN if unsafe { (*(lp.0 as *const NMLVKEYDOWN)).wVKey } == 13 => {
                            if let Some(i) = state.visible_index() {
                                state.open(i, false);
                            }
                        }
                        _ => {}
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
pub(super) fn show(
    owner: HWND,
    identity: pane_input::Identity,
    profile: &Path,
    folder: Option<&Path>,
) -> Result<()> {
    create(owner, identity, profile, folder, true).map(|_| ())
}
fn create(
    owner: HWND,
    identity: pane_input::Identity,
    profile: &Path,
    folder: Option<&Path>,
    activate: bool,
) -> Result<HWND> {
    unsafe {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_PROGRESS_CLASS,
        })
        .ok()?;
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        RegisterClassW(&WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(procedure),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(102usize as *const u16)).unwrap_or_default(),
            ..Default::default()
        });
        let visual = Rc::new(view::Appearance::new(profile, owner));
        let dpi = visual.scaled(if owner.0.is_null() {
            windows::Win32::UI::HiDpi::GetDpiForSystem().max(96)
        } else {
            GetDpiForWindow(owner).max(96)
        });
        let mut pos = RECT::default();
        if !owner.0.is_null() {
            let _ = GetWindowRect(owner, &mut pos);
        }
        let w = dip(940, dpi)
            .min(GetSystemMetrics(SM_CXSCREEN) - 24)
            .max(540);
        let h = dip(448, dpi)
            .min(GetSystemMetrics(SM_CYSCREEN) - 60)
            .max(310);
        if owner.0.is_null() {
            pos.left = (GetSystemMetrics(SM_CXSCREEN) - w) / 2 - 18;
            pos.top = (GetSystemMetrics(SM_CYSCREEN) - h) / 2 - 18;
        }
        let title = wide(tr("空间清理"));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            if activate {
                (pos.left + 18)
                    .min(GetSystemMetrics(SM_CXSCREEN) - w - 10)
                    .max(0)
            } else {
                pos.left
            },
            if activate {
                (pos.top + 18)
                    .min(GetSystemMetrics(SM_CYSCREEN) - h - 48)
                    .max(0)
            } else {
                pos.top
            },
            w,
            h,
            (!owner.0.is_null()).then_some(owner),
            None,
            Some(instance),
            None,
        )?;
        let result = (|| -> Result<()> {
            let child = |class: PCWSTR, label: &str, id: usize, style: WINDOW_STYLE| {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(wide(tr(label)).as_ptr()),
                    WS_CHILD | WS_VISIBLE | style,
                    0,
                    0,
                    10,
                    10,
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )
            };
            let button = |title: &str, id: usize| -> Result<HWND> {
                let h = child(w!("BUTTON"), title, id, WS_TABSTOP)?;
                // The shared button renderer selects the primary face via IDOK.
                // Each control retains its real command ID and native input handling.
                visual.buttons.attach(
                    h,
                    if matches!(id, RECYCLE | board::FINISH | START) {
                        IDOK.0
                    } else {
                        IDCANCEL.0
                    },
                )?;
                Ok(h)
            };
            let mut board = board::Board::default();
            board.list = child(
                WC_LISTVIEWW,
                "",
                board::LIST,
                WS_TABSTOP
                    | WS_CLIPCHILDREN
                    | WINDOW_STYLE(
                        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER,
                    ),
            )?;
            board.finish = button("完成", board::FINISH)?;
            board.bin = button("打开回收站", board::BIN)?;
            board.save = button("完成选择", board::SAVE)?;
            for (i, slot) in board.filters.iter_mut().enumerate() {
                *slot = child(w!("BUTTON"), "", board::TAB_ALL + i, WS_TABSTOP)?;
                visual.buttons.attach_filter(*slot, i)?;
            }
            let switch = button("切换磁盘  ▾", SWITCH)?;
            let rules_button = button("清理规则", RULES)?;
            let early = button("先看已扫结果", EARLY)?;
            let start = button("开始扫描", START)?;
            let demo = button("试用样例", DEMO)?;
            let pick = button("换个文件夹", PICK)?;
            let retry = button("重新扫描", RETRY)?;
            let more = button("更多  ▾", MORE)?;
            let review = button("查看保留项", REVIEW)?;
            let back = button("返回", BACK)?;
            let location = button("打开所在位置", LOCATION)?;
            let other = button("查看保留文件", OTHER)?;
            let recycle = button("移入回收站…", RECYCLE)?;
            let stop = button("停止扫描", STOP)?;
            let label = WINDOW_STYLE(0x80 | 0x4000);
            let title = child(w!("STATIC"), "", TITLE, label)?;
            let scope = child(w!("STATIC"), "", 117, WINDOW_STYLE(0x80 | 0x8000))?;
            let notice = child(w!("STATIC"), "", 104, label)?;
            let subhead = child(w!("STATIC"), "", 127, label)?;
            let summary = child(w!("STATIC"), "", SUMMARY, label)?;
            let progress_bar = child(PROGRESS_CLASSW, "", 128, WINDOW_STYLE(PBS_MARQUEE))?;
            let all = child(
                w!("BUTTON"),
                "全选",
                ALL,
                WS_TABSTOP | WINDOW_STYLE(BS_3STATE as u32),
            )?;
            visual.buttons.attach(all, -1)?;
            let table = child(
                WC_LISTVIEWW,
                "",
                105,
                WS_TABSTOP
                    | WS_CLIPCHILDREN
                    | WINDOW_STYLE(
                        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER,
                    ),
            )?;
            let detail = child(
                w!("EDIT"),
                "",
                106,
                WS_TABSTOP
                    | WS_VSCROLL
                    | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            )?;
            let status = child(w!("STATIC"), "", 107, label)?;
            let palette = visual.palette.get();
            for h in [table, board.list] {
                list::style(
                    h,
                    crate::utility_panel::rgb(palette.content),
                    crate::utility_panel::composite(palette.text, palette.content),
                );
            }
            SendMessageW(
                table,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                Some(WPARAM(LVS_EX_CHECKBOXES as usize)),
                Some(LPARAM(LVS_EX_CHECKBOXES as isize)),
            );
            for (i, title) in ["文件或目录", "说明", "大小", "类型"]
                .into_iter()
                .enumerate()
            {
                list::heading(table, i, tr(title), 100, true);
                list::heading(board.list, i, "", 100, true);
            }
            list::heading(board.list, 4, "", 100, true);
            let mut state = State {
                board,
                last_visible: None,
                user_sized: false,
                hwnd,
                start,
                more,
                retry,
                title,
                summary,
                subhead,
                progress_bar,
                all,
                pick,
                demo,
                recycle,
                scope,
                location,
                other,
                batch: false,
                recycled: 0,
                failed: 0,
                owner,
                identity,
                profile: profile.to_owned(),
                folder: flow::default_folder(folder),
                previous_folder: flow::default_folder(folder),
                current_disk: None,
                before_free: None,
                visual: visual.clone(),
                cards: Vec::new(),
                switch,
                rules_button,
                early,
                stop,
                notice,
                table,
                detail,
                status,
                job: None,
                rows: vec![],
                progress: 0,
                mode: Mode::Smart,
                stage: Mode::Zip,
                dpi,
                font: HFONT::default(),
                heading: HFONT::default(),
                results: false,
                reviewing: false,
                review,
                back,
                other_rows: vec![],
                saved_checks: Default::default(),
                saved_index: 0,
                result_message: String::new(),
            };
            for table in [state.table, state.board.list] {
                category_paint::attach_table(table, &visual)?;
                category_paint::attach_header(table, &visual)?;
            }
            category_paint::attach_progress(state.progress_bar, &visual)?;
            state.font();
            zsdesk_windows::theme::round_corners(hwnd, false);
            state.apply_theme();
            state.home(None);
            ensure!(
                SetTimer(Some(hwnd), TIMER, 120, None) != 0,
                "{}",
                tr("无法启动扫描计时器")
            );
            let focus = if state.cards.is_empty() {
                pick
            } else {
                state.board.list
            };
            if activate && folder.is_some_and(drive_root) {
                state.change_folder(folder.unwrap().to_owned());
            }
            let focus = if state.job.is_some() {
                state.stop
            } else {
                focus
            };
            let ticket = Box::new(Rc::new(WindowData {
                visual,
                state: RefCell::new(state),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ticket) as isize);
            if activate {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(focus));
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = DestroyWindow(hwnd);
        }
        result.map(|_| hwnd)
    }
}

#[cfg(test)]
#[path = "space_audit/window_tests.rs"]
mod tests;
