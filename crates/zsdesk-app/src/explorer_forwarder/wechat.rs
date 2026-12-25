//! Explorer may expose the target once before masking and then report an
//! empty selection while its list is populated. Keep only a witnessed single
//! child of this candidate's current directory, never a guessed file.
use super::{same_path, supported_source, visibility_guard::LEASE_MS};
use std::path::{Path, PathBuf};

pub(crate) fn message_folder(folder: &Path) -> bool {
    folder.components().any(|part| {
        let name = part.as_os_str();
        name.eq_ignore_ascii_case("xwechat_files") || name.eq_ignore_ascii_case("WeChat Files")
    })
}

pub(super) fn can_observe_loading(origin: Option<bool>, folder: &Path, items: &[PathBuf]) -> bool {
    origin.is_some_and(|wechat| wechat || message_folder(folder))
        && folder.is_absolute()
        && items.len() == 1 && supported_source(folder,items)
}

#[derive(Default)]
pub(super) struct Selection {
    last: Option<(PathBuf, u64)>,
    pub first_count: Option<usize>,
    pub first_file_at: Option<u64>,
    pub recovered: bool,
}

impl Selection {
    pub fn observe(&mut self, folder: &Path, items: &mut Vec<PathBuf>, now: u64) {
        self.first_count.get_or_insert(items.len());
        if !items.is_empty() {
            self.first_file_at.get_or_insert(now);
        }
        match items.as_slice() {
            [item] if supported_source(folder, items) => self.last = Some((item.clone(), now)),
            [] => {
                let Some((item, at)) = self.last.as_ref() else {
                    return;
                };
                // Empty-view stability is not the lifetime of a witnessed item.
                // A cold launch or a large monthly folder can take much longer.
                // The caller still enforces the original window lease deadline.
                if now.saturating_sub(*at) >= LEASE_MS
                    || !item
                        .parent()
                        .is_some_and(|parent| same_path(parent, folder))
                {
                    self.last = None;
                    return;
                }
                items.push(item.clone());
                self.recovered = true;
            }
            _ => self.last = None,
        }
    }
    pub fn forget(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_wechat_directory_components_are_recognized() {
        assert!(message_folder(Path::new(
            r"G:\微信\xwechat_files\user\msg\file"
        )));
        assert!(message_folder(Path::new(
            r"D:\WeChat Files\user\FileStorage"
        )));
        assert!(!message_folder(Path::new(r"D:\backup-xwechat_files\file")));
        assert!(!message_folder(Path::new(r"D:\WeChat\file")));
    }

    #[test]
    fn first_selection_survives_hide_but_not_another_folder_or_another_window() {
        let dir = Path::new(r"G:\xwechat_files\user\msg\file");
        let file = dir.join("报告, 甲.pdf");
        let mut observed = Selection::default();
        observed.observe(dir, &mut vec![file.clone()], 859);
        let mut after_hide = Vec::new();
        observed.observe(dir, &mut after_hide, 945);
        assert_eq!(after_hide, [file.clone()]);
        assert!(observed.recovered);
        let mut other = Vec::new();
        Selection::default().observe(dir, &mut other, 960);
        assert!(other.is_empty());
        observed.observe(Path::new(r"G:\other"), &mut other, 1010);
        observed.observe(dir, &mut other, 1050);
        assert!(other.is_empty());
        observed.observe(dir, &mut vec![file], 1100);
        observed.observe(dir, &mut other, 1100 + LEASE_MS);
        assert!(other.is_empty());
    }

    #[test]
    fn newer_selection_wins_and_empty_reads_do_not_renew_the_hold() {
        let dir = Path::new(r"D:\WeChat Files\user");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let mut observed = Selection::default();
        observed.observe(dir, &mut Vec::new(), 0);
        observed.observe(dir, &mut vec![a.clone()], 10);
        observed.observe(dir, &mut vec![b.clone()], 20);
        let mut latest = Vec::new();
        observed.observe(dir, &mut latest, 1400);
        assert_eq!(latest, [b.clone()]);
        latest.clear();
        observed.observe(dir, &mut latest, 20 + LEASE_MS);
        assert!(latest.is_empty());
        observed.observe(dir, &mut vec![a.clone()], LEASE_MS+100);
        observed.observe(dir, &mut vec![a, b], LEASE_MS+110);
        observed.observe(dir, &mut latest, LEASE_MS+130);
        assert!(latest.is_empty());
    }

    #[test]
    fn transient_file_after_mask_survives_slow_monthly_folder_but_cannot_authorize_close() {
        let folder=Path::new(r"E:\xwechat_files\wxid_test\msg\file\2026-12");
        let path=folder.join("定位, 报告.pdf");
        let single=std::slice::from_ref(&path);
        assert!(can_observe_loading(Some(false),folder,single));
        assert!(!can_observe_loading(None,folder,single));
        assert!(!can_observe_loading(Some(true),folder,&[]));
        assert!(!can_observe_loading(Some(true),folder,&[PathBuf::from(r"E:\other\a.txt")]));
        let other=Path::new(r"E:\other");
        assert!(!can_observe_loading(Some(false),other,&[other.join("a.txt")]));
        let mut memory=Selection::default();
        memory.observe(folder,&mut single.to_vec(),100);
        let mut after=Vec::new();
        memory.observe(folder,&mut after,4100);
        assert_eq!(after,single);
        assert!(memory.recovered);
    }
}
