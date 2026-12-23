//! Per-directory Name widths. Only a change across a real header gesture is
//! recorded. Shell layout restoration and automatic sizing never create overrides.
use super::*;
use zsdesk_core::model::explorer::ColumnPreferences;

pub(super) const WATCH: usize = 0x5bd4;
pub(super) struct Drag {
    source: pane_input::Identity,
    folder: PathBuf,
    initial: (u32, u32),
}

impl WindowState {
    pub(super) fn name_column_press(&mut self, msg: &MSG) {
        if self.picker.is_some() || self.pending.is_some() || self.queued.is_some() {
            return;
        }
        let Some((view, source)) = self.file_view_for_input(msg.hwnd) else {
            return;
        };
        if source != self.browser_source {
            return;
        }
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(view, &mut bounds) }.is_err()
            || msg.pt.y < bounds.top
            || msg.pt.y > bounds.top + self.s(64)
        {
            return;
        }
        let Some(folder) = self.current_location().as_path() else {
            return;
        };
        let Some(identity) = self.identity_for_source(source) else {
            return;
        };
        let Some(width) = self
            .browser
            .as_ref()
            .and_then(ExplorerBrowserHost::name_width)
        else {
            return;
        };
        self.name_drag = Some(Drag {
            source: identity,
            folder: ColumnPreferences::folder_key(folder),
            initial: width,
        });
        unsafe {
            SetTimer(Some(self.hwnd), WATCH, 80, None);
        }
    }
    pub(super) fn finish_name_width(&mut self) {
        let Some(drag) = self.name_drag.take() else {
            return;
        };
        let _ = unsafe { KillTimer(Some(self.hwnd), WATCH) };
        if self.identity_for_source(drag.source.source) != Some(drag.source)
            || self.picker.is_some()
        {
            return;
        }
        let browser = if self.browser_source == drag.source.source {
            self.browser.as_ref()
        } else {
            self.other_pane.browser.as_ref()
        };
        let Some(width) = browser.and_then(ExplorerBrowserHost::name_width) else {
            return;
        };
        if width.1 != drag.initial.1 || width.0 == drag.initial.0 {
            return;
        }
        self.save_name_width(drag.folder, Some(width));
    }
    fn save_name_width(&mut self, key: PathBuf, width: Option<(u32, u32)>) {
        match storage::update_shared_ui(&self.config_path, |ui| {
            let widths = &mut ui.manual_name_widths;
            if let Some(value) = width {
                if widths.len() >= ColumnPreferences::MAX_CUSTOM_FOLDERS
                    && !widths.contains_key(&key)
                {
                    widths.pop_first();
                }
                widths.insert(key, value);
            } else {
                widths.remove(&key);
            }
            widths.clone()
        }) {
            Ok(widths) => self.session.ui.manual_name_widths = widths,
            Err(e) => self.show_message(zsdesk_core::tr_format!("保存会话失败：{e}", e = e)),
        }
    }
    pub(super) fn reset_name_width(&mut self) {
        if let Some(path) = self.current_location().as_path() {
            let key = ColumnPreferences::folder_key(path);
            self.save_name_width(key, None);
            if let Some(browser) = self.browser.as_ref() {
                browser.fit_name_column(self.font);
            }
        }
    }
    pub(super) fn fit_name_widths(&self) {
        if self.picker.is_some() {
            return;
        }
        if self.name_drag.is_some() {
            self.schedule_name_fit();
            return;
        }
        let fit = |browser: &ExplorerBrowserHost, location: &ShellLocation| {
            if let Some(path) = location.as_path() {
                let key = ColumnPreferences::folder_key(path);
                if let Some(&(width, dpi)) = self.session.ui.manual_name_widths.get(&key) {
                    if browser.apply_name_width(width, dpi) {
                        return;
                    }
                }
            }
            if self.session.ui.auto_name_width {
                browser.fit_name_column(self.font);
            }
        };
        if self.pending.is_none() && self.queued.is_none() {
            if let Some(b) = self.browser.as_ref() {
                fit(b, self.current_location());
            }
        }
        if self.session.ui.dual_pane && self.other_pane.ready_for_columns() {
            let pane = &self.session.secondary_pane;
            if let (Some(b), Some(tab)) = (
                self.other_pane.browser.as_ref(),
                pane.tabs.get(pane.active_tab),
            ) {
                fit(b, tab.current());
            }
        }
    }
}
