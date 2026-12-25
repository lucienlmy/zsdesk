//! Keep the folder scan, review and completed states distinct. The list contains
//! only the page being viewed. The other page never contributes checked items.
use super::*;

pub(super) const REVIEW: usize = 1271;
pub(super) const BACK: usize = 1272;

fn useful_folder(folder: Option<&Path>) -> Option<PathBuf> {
    folder
        .filter(|p| p.is_absolute() && p.file_name().is_some())
        .map(Path::to_path_buf)
        .or_else(|| dirs::download_dir().filter(|p| p.is_absolute() && p.file_name().is_some()))
}

pub(super) fn default_folder(folder: Option<&Path>) -> Option<PathBuf> {
    useful_folder(folder)
}

impl State {
    pub(super) fn home(&mut self, message: Option<&str>) {
        self.board.reset();
        self.results = false;
        self.batch = false;
        self.job = None;
        self.mode = Mode::Smart;
        self.current_disk = None;
        self.folder = self.previous_folder.clone();
        self.before_free = None;
        self.refresh_drives();
        self.fit_rows(self.cards.len(), false);
        self.populate_board();
        self.reviewing = false;
        self.rows.clear();
        self.other_rows.clear();
        self.saved_checks.clear();
        list::clear(self.table);
        set(self.title, "选择要清理的磁盘");
        set(
            self.notice,
            message.unwrap_or("单击磁盘开始扫描，或选择一个文件夹核对压缩包、旧版本和重复文件。"),
        );
        set(
            self.scope,
            if self.cards.is_empty() {
                "未发现可用的固定磁盘，请选择文件夹"
            } else {
                ""
            },
        );
        set(self.pick, "选择文件夹");
        set(self.start, "开始扫描");
        set(self.demo, "试用样例");
        set(self.more, "更多检查");
        set(self.switch, "切换磁盘");
        self.toggle();
    }
    pub(super) fn has_actions(&self) -> bool {
        !self.reviewing && self.rows.iter().any(eligible)
    }
    pub(super) fn page_changed(&mut self) {
        if self.board.page != Page::Off {
            self.show_other();
            return;
        }
        if !self.results || self.job.is_some() || (!self.reviewing && self.other_rows.is_empty()) {
            return;
        }
        if !self.reviewing {
            self.saved_checks = self
                .rows
                .iter()
                .enumerate()
                .filter(|(i, r)| eligible(r) && self.checked(*i))
                .map(|(_, r)| r.path.clone())
                .collect();
            self.saved_index = list::selected(self.table).unwrap_or(0);
        }
        std::mem::swap(&mut self.rows, &mut self.other_rows);
        self.reviewing = !self.reviewing;
        self.refresh_results();
    }
    pub(super) fn finish(&mut self, message: &str) {
        let was_batch = self.batch;
        self.job = None;
        set(self.switch, "切换磁盘");
        self.batch = false;
        self.results = true;
        self.reviewing = false;
        self.saved_checks.clear();
        self.saved_index = 0;
        self.result_message = message.to_owned();
        if was_batch {
            self.board.after = self
                .current_disk
                .as_ref()
                .and_then(|d| scan::drive::disk(&d.root).filter(|now| d.same(now)))
                .map(|v| v.free);
            self.board.complete();
            self.fit_rows(0, false);
            self.show_groups();
            return;
        }
        if self.grouped() {
            self.board.load(std::mem::take(&mut self.rows));
            if self.mode == Mode::Smart && self.board.attachments_only() {
                self.board.page = Page::Inspect;
            }
            self.fit_rows(self.board.group_indices().len(), true);
            self.show_groups();
            return;
        }
        if self.overview() {
            self.rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
        } else {
            let (mut candidates, held): (Vec<_>, Vec<_>) = std::mem::take(&mut self.rows)
                .into_iter()
                .partition(eligible);
            candidates.sort_by_key(|r| std::cmp::Reverse(r.bytes));
            self.rows = candidates;
            self.other_rows = held;
        }
        self.refresh_results();
    }
    pub(super) fn overview(&self) -> bool {
        matches!(
            self.mode,
            Mode::Development | Mode::Current | Mode::Applications
        )
    }
    pub(super) fn refresh_results(&mut self) {
        unsafe {
            SendMessageW(self.table, WM_SETREDRAW, Some(WPARAM(0)), None);
        }
        list::clear(self.table);
        for (i, r) in self.rows.iter().enumerate() {
            self.draw_row(i);
            if !self.reviewing && eligible(r) && self.saved_checks.contains(&r.path) {
                self.set_checkbox(i, 0x2000);
            }
        }
        if !self.rows.is_empty() {
            let i = if self.reviewing {
                0
            } else {
                self.saved_index.min(self.rows.len() - 1)
            };
            list::select(self.table, i);
        }
        unsafe {
            SendMessageW(self.table, WM_SETREDRAW, Some(WPARAM(1)), None);
            let _ = InvalidateRect(Some(self.table), None, true);
        }
        let n = self.rows.len();
        let bytes = self
            .rows
            .iter()
            .map(|x| x.bytes)
            .fold(0u64, u64::saturating_add);
        let summary = if self.volume_mode() {
            self.drive_summary()
        } else if self.reviewing {
            format!("{} {} {}", tr("已保留"), n, tr("项"))
        } else if self.overview() {
            format!("{}   ·   {}", scan_name(self.mode), size(bytes))
        } else if n > 0 {
            format!("{} {} {}   ·   {}", tr("可清理"), n, tr("项"), size(bytes))
        } else if self.recycled > 0 {
            format!("{} {} {}", tr("已移入回收站"), self.recycled, tr("项"))
        } else if self.failed > 0 {
            tr("未完成回收").into()
        } else if self.result_message.is_empty() {
            tr("没有可清理的副本").into()
        } else {
            tr("本次没有可清理的副本").into()
        };
        set(self.summary, &summary);
        if n == 0 {
            set(self.title, &summary);
            let empty_hint = if self.volume_mode() {
                if self.before_free.is_some() {
                    self.snapshot_hint()
                } else if !self.result_message.is_empty() {
                    self.result_message.clone()
                } else {
                    "未发现可回收项目，请切换磁盘或选择文件夹。".to_owned()
                }
            } else if self.recycled > 0 || self.failed > 0 {
                self.result_message.clone()
            } else if !self.other_rows.is_empty() {
                format!(
                    "{} {} {}",
                    tr("已保留"),
                    self.other_rows.len(),
                    tr("项，原件和不同内容的版本都还在。")
                )
            } else if self.result_message.is_empty() {
                tr("没有发现符合条件的文件。").to_owned()
            } else {
                self.result_message.clone()
            };
            set(self.notice, &empty_hint);
            set(
                self.scope,
                &self
                    .folder
                    .as_ref()
                    .filter(|_| scan_folder(self.mode))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            );
        }
        let hint = if self.volume_mode() && !self.reviewing {
            self.snapshot_hint()
        } else if self.reviewing {
            tr("这里只供查看，不会移入回收站。").to_string()
        } else if self.overview() {
            tr("此页只统计占用。要勾选并清理文件，请点下方的“选盘清理”。").to_string()
        } else if self.recycled > 0 || self.failed > 0 {
            self.result_message.clone()
        } else {
            let path = self
                .folder
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if self.result_message.is_empty() {
                path
            } else {
                format!("{}  {}", self.result_message, path)
            }
        };
        set(self.subhead, &hint);
        set(
            self.review,
            &if self.reviewing {
                tr("返回清理结果").into()
            } else if self.failed > 0 {
                tr("查看跳过原因").into()
            } else {
                format!("{} ({})", tr("查看保留项"), self.other_rows.len())
            },
        );
        set(
            self.back,
            if self.volume_mode() && !self.reviewing {
                "选盘"
            } else {
                tr("返回")
            },
        );
        set(
            self.all,
            if self.volume_mode() {
                "建议项"
            } else {
                tr("全选")
            },
        );
        set(self.pick, tr("换个文件夹"));
        set(self.retry, tr("重新扫描"));
        let tip = if self.reviewing {
            tr("双击定位文件")
        } else if self.recycled > 0 {
            tr("需要还原时，请打开 Windows 回收站。")
        } else if self.rows.is_empty() {
            tr("可以换一个文件夹继续扫描。")
        } else {
            if self.volume_mode() && !self.has_actions() {
                "本盘只有待核对或受保护项目，双击可定位。"
            } else {
                tr("单击查看详情，双击定位文件")
            }
        };
        set(self.status, tip);
        if self.overview() {
            set(self.start, "选盘清理");
        }
        self.toggle();
        // The list has an initial size of 10x10 when its parent page is
        // hidden. Only ensure the selected row after the final layout.
        if let Some(i) = list::selected(self.table) {
            unsafe {
                SendMessageW(
                    self.table,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(i)),
                    Some(LPARAM(0)),
                );
            }
        }
        self.last_visible = self.visible_index();
        self.selection_changed();
    }
    pub(super) fn back(&mut self) {
        if self.job.is_some() {
            return;
        }
        if self.board.page != Page::Off {
            self.board_back();
            return;
        }
        if self.reviewing {
            self.page_changed();
        } else {
            self.home(None);
        }
    }
}

/// The direct entry uses the exact same event loop state, confirmation and
/// file verification as the explorer command. No test host or shell takeover.
pub(crate) fn standalone(profile: &Path) -> Result<()> {
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    unsafe {
        OleInitialize(None)?;
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                OleUninitialize();
            }
        }
    }
    let _apartment = Apartment;
    let requested = std::env::args_os().nth(2).map(PathBuf::from);
    if let Some(p) = &requested {
        ensure!(
            scan::drive::disk(p).is_some(),
            "清理入口仅接受本地固定磁盘的盘符根路径"
        );
    }
    let hwnd = create(
        HWND::default(),
        pane_input::Identity {
            source: 0,
            tab: 0,
            epoch: 0,
        },
        profile,
        requested.as_deref(),
        true,
    )?;
    loop {
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            break;
        }
        let mut message = MSG::default();
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if status < 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        if status == 0 {
            break;
        }
        if message.message == WM_KEYDOWN && message.wParam.0 == 27 {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ticket;
            if !ptr.is_null() {
                let state = unsafe { (*ptr).clone() };
                let command = {
                    let s = state.borrow();
                    if s.job.is_some() {
                        STOP
                    } else if s.results {
                        BACK
                    } else {
                        0
                    }
                };
                if command == 0 {
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                } else {
                    unsafe {
                        SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(command)), None);
                    }
                }
                continue;
            }
        }
        if message.message == WM_KEYDOWN && message.wParam.0 == 13 {
            let id = unsafe { GetDlgCtrlID(message.hwnd) } as usize;
            if matches!(
                id,
                FIRST
                    ..=LAST
                        | board::TAB_ALL
                        | board::TAB_AUTO
                        | board::TAB_MANUAL
                        | board::SAVE
                        | board::FINISH
                        | board::BIN
                        | SWITCH
                        | RULES
                        | EARLY
                        | START
                        | PICK
                        | DEMO
                        | MORE
                        | RETRY
                        | REVIEW
                        | BACK
                        | LOCATION
                        | OTHER
                        | ALL
                        | STOP
                        | RECYCLE
            ) {
                unsafe {
                    SendMessageW(message.hwnd, BM_CLICK, None, None);
                }
                continue;
            }
        }
        if message.message == WM_KEYDOWN && message.wParam.0 == 9 {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_SHIFT};
            if let Ok(next) = unsafe {
                GetNextDlgTabItem(hwnd, Some(message.hwnd), GetKeyState(VK_SHIFT.0 as i32) < 0)
            } {
                let _ = unsafe { SetFocus(Some(next)) };
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}
