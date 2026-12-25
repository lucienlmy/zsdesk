//! Move a local Explorer session into a portable profile only after consent.
//! A running window still owns its saved tabs, so a manual import is committed
//! by the next profile host before it starts any window or resident workers.
use super::*;
use anyhow::ensure;
use std::io::Read;
use windows::{
    core::{w, PCWSTR},
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
};
use zsdesk_core::{
    i18n::text as tr,
    model::explorer::{ExplorerTab, ShellLocation, StartupLocation},
};
use zsdesk_ui::menus::{self, MenuItemSpec, MenuSpec, UiCommand};

const SESSION: &str = "explorer-session.json";
const PENDING: &str = "portable-session.pending.json";
const LIMIT: u64 = 32 * 1024 * 1024;

pub(crate) fn active(profile: &Path) -> bool {
    !crate::edition::desktop_only()
        && portable_dir()
            .is_some_and(|dir| crate::explorer_forwarder::same_path(profile, &dir.join(SESSION)))
}

pub(crate) fn pending(profile: &Path) -> bool {
    profile.with_file_name(PENDING).is_file()
}

fn local_source() -> PathBuf {
    default_profile(&profile_home(), None)
}

fn selected_source(folder: &Path) -> Result<PathBuf> {
    let direct = folder.join(SESSION);
    let nested = folder.join("data").join(SESSION);
    if direct.is_file() {
        return Ok(direct);
    }
    ensure!(
        nested.is_file(),
        "未找到 explorer-session.json，请选择旧版程序目录或它的 data 目录"
    );
    Ok(nested)
}

fn read_session(path: &Path) -> Result<(ExplorerSession, Vec<u8>)> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("无法读取 {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "会话文件无效或超过 32 MiB"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "会话文件过大");
    let value = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
        .context("会话格式无效，已保留原配置")?;
    Ok((value, bytes))
}

fn location(target: &ShellLocation) -> Result<()> {
    match target {
        ShellLocation::Shell { .. } => crate::app::validate_window_location(target),
        _ => crate::profile_sync::validate_target(target),
    }
}

fn incoming(mut old: ExplorerSession, current: &ExplorerSession) -> Result<ExplorerSession> {
    ensure!(
        old.tabs.len() + old.secondary_pane.tabs.len() <= 4096 && old.next_id < u64::MAX - 100_000,
        "旧版会话的标签页数量或编号无效"
    );
    crate::profile_sync::validate_bookmark_tree(&old.bookmarks, location)?;
    let mut ids = std::collections::HashSet::new();
    for tab in old.tabs.iter_mut().chain(&mut old.secondary_pane.tabs) {
        ensure!(
            tab.id < u64::MAX - 100_000 && ids.insert(tab.id),
            "标签页编号无效或重复"
        );
        tab.normalize();
        location(tab.current())?;
        // Carry the open location and lock, not stale selection PIDLs or
        // navigation history from a different Shell session.
        let mut next = ExplorerTab::new(tab.id, tab.current().clone());
        next.locked = tab.locked;
        *tab = next;
    }
    old.ui = crate::profile_sync::imported_ui(&current.ui, &old.ui)?;
    old.ui.startup_location = StartupLocation::RestoreSession;
    old.normalize();
    Ok(old)
}

fn import_candidate(source: &Path, profile: &Path) -> Result<ExplorerSession> {
    if profile.try_exists()? {
        ensure!(
            fs::canonicalize(source)? != fs::canonicalize(profile)?,
            "已选择当前配置目录"
        );
    }
    let current = if profile.try_exists()? {
        read_session(profile)?.0
    } else {
        default_session()
    };
    incoming(read_session(source)?.0, &current)
}

fn stage(profile: &Path, session: &ExplorerSession) -> Result<()> {
    let _guard = SAVE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("会话保存锁异常"))?;
    let path = profile.with_file_name(PENDING);
    ensure!(
        !profile.with_file_name("webdav-pending.json").try_exists()?,
        "已有待恢复的云端配置，请先完成或取消云端恢复"
    );
    ensure!(
        !path.try_exists()?,
        "已有待导入的配置，请先取消或完全退出后重新启动"
    );
    let bytes = serde_json::to_vec_pretty(session)?;
    ensure!(bytes.len() as u64 <= LIMIT, "会话文件过大");
    write_atomic(&path, &bytes)?;
    Ok(())
}

fn commit(profile: &Path) -> Result<()> {
    let staged = profile.with_file_name(PENDING);
    ensure!(
        !profile.with_file_name("webdav-pending.json").try_exists()?,
        "已有待恢复的云端配置"
    );
    let (current, original) = if profile.try_exists()? {
        let (value, bytes) = read_session(profile)?;
        (value, Some(bytes))
    } else {
        (default_session(), None)
    };
    let imported = incoming(read_session(&staged)?.0, &current)?;
    if let Some(bytes) = original {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let backup = profile.with_file_name(format!("before-import-{stamp}"));
        fs::create_dir(&backup)?;
        write_atomic(&backup.join(SESSION), &bytes)?;
        ensure!(fs::read(profile)? == bytes, "当前配置已变化，导入已停止");
    }
    // Claim the pending file first. A failure must not silently replay a
    // replacement on every subsequent start. The original source is untouched.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let claimed = staged.with_extension(format!("{nonce}.applying"));
    fs::rename(&staged, &claimed)?;
    save(profile, &imported)?;
    let _ = fs::remove_file(claimed);
    Ok(())
}

fn prompt(owner: Option<HWND>, source: &Path, first: bool) -> bool {
    let effect = if first {
        "是否把旧版的常用设置、收藏和上次打开的标签页复制到本便携版？\n选择“否”将使用独立的新配置。"
    } else {
        "是否导入常用设置、收藏和标签页？\n完全退出后重启时生效。届时会先将当前会话备份到 data 下的 before-import-时间戳 目录，再替换当前会话。"
    };
    let text = format!("{effect}\n\n来源  {}\n\n将按上次会话启动。原配置保留，不导入系统接管、外部程序和账号信息。", source.display());
    let text: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(text.as_ptr()),
            w!("ZSDesk · 导入旧版配置"),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}

fn report(error: anyhow::Error) {
    let text: Vec<_> =
        format!("导入未完成，当前配置已保留。\n{error:#}\n请从“配置目录”重新选择旧版配置。")
            .encode_utf16()
            .chain(Some(0))
            .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("ZSDesk"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

fn initialize(profile: &Path, source: &Path, confirm: impl FnOnce() -> bool) -> Result<()> {
    if profile.try_exists()? || !source.is_file() || !confirm() {
        return Ok(());
    }
    let session = import_candidate(source, profile)?;
    let _guard = SAVE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("会话保存锁异常"))?;
    ensure!(!profile.try_exists()?, "配置已由其他窗口创建，未覆盖");
    save_unlocked(profile, &session)
}

pub(crate) fn offer_first_run(profile: &Path) {
    if !active(profile) || profile.exists() || pending(profile) {
        return;
    }
    let source = local_source();
    if let Err(e) = initialize(profile, &source, || prompt(None, &source, true)) {
        report(e);
    }
}

pub(crate) fn apply_pending(profile: &Path) {
    if !active(profile) || !pending(profile) {
        return;
    }
    if let Err(e) = commit(profile) {
        let staged = profile.with_file_name(PENDING);
        if staged.is_file() {
            let _ = fs::rename(
                &staged,
                staged.with_extension(format!("{}.rejected", std::process::id())),
            );
        }
        report(e);
    }
}

pub(crate) fn configure_menu(menu: &mut MenuSpec, profile: &Path) {
    for slot in &mut menu.items {
        let MenuItemSpec::Submenu { menu, .. } = slot else {
            continue;
        };
        if !menu.items.iter().any(|item| matches!(item,
            MenuItemSpec::Command { command: UiCommand::Custom { id, .. }, .. } if id == "profile-open")) { continue; }
        // The normal profile selector is intentionally inactive in portable mode.
        menu.items.retain(|item| !matches!(item,
            MenuItemSpec::Command { command: UiCommand::Custom { id, .. }, .. } if id == "profile-folder" || id == "profile-default"));
        if pending(profile) {
            menu.items.insert(
                1,
                menus::item(tr("取消旧版配置导入"), "profile-import-cancel"),
            );
        } else {
            menu.items.insert(
                1,
                menus::item(
                    tr("从本机旧版导入设置、收藏和标签页…"),
                    "profile-import-local",
                ),
            );
            menu.items.insert(
                2,
                menus::item(tr("从旧版文件夹导入…"), "profile-import-folder"),
            );
        }
        break;
    }
}

pub(crate) fn manual(owner: HWND, profile: &Path, id: &str) -> Result<Option<&'static str>> {
    ensure!(active(profile), "当前未使用便携配置");
    let source = match id {
        "profile-import-cancel" => {
            fs::remove_file(profile.with_file_name(PENDING))?;
            return Ok(Some("已取消导入，当前配置没有变化"));
        }
        "profile-import-local" => {
            let source = local_source();
            ensure!(
                source.is_file(),
                "未找到本机旧版会话，请使用“从旧版文件夹导入…”选择旧版程序或 data 目录"
            );
            source
        }
        "profile-import-folder" => {
            let Some(folder) =
                zsdesk_windows::desktop::pick_folder(owner, tr("选择旧版程序目录或配置目录"))
            else {
                return Ok(None);
            };
            selected_source(&folder)?
        }
        _ => return Ok(None),
    };
    if !prompt(Some(owner), &source, false) {
        return Ok(None);
    }
    stage(profile, &import_candidate(&source, profile)?)?;
    Ok(Some(
        "已安排导入。请完全退出 ZSDesk（包括托盘和桌面格子）后重开。可在“配置目录”取消导入。",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Result<Self> {
            let path = std::env::temp_dir().join(format!(
                "portable-session-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
        fn old(&self) -> Result<PathBuf> {
            let mut old = default_session();
            old.ui.thumbnail_folder_sizes = true;
            old.ui.startup_location = StartupLocation::ThisPc;
            old.ui.file_dialog_takeover = !default_session().ui.file_dialog_takeover;
            old.ui.everything_executable = Some(self.0.join("old.exe"));
            old.tabs.push(ExplorerTab::new(
                2,
                ShellLocation::Path(self.0.join("图片 A")),
            ));
            old.tabs[1].locked = true;
            old.active_tab = 1;
            old.secondary_pane.tabs.push(ExplorerTab::new(
                3,
                ShellLocation::Path(self.0.join("项目 B")),
            ));
            old.ui.dual_pane = true;
            old.bookmarks = vec![
                Bookmark::folder(4, "分类".into(), None),
                Bookmark::link(5, "项目".into(), old.tabs[1].current().clone(), Some(4)),
            ];
            old.next_id = 6;
            let path = self.0.join("旧版/data").join(SESSION);
            save(&path, &old)?;
            Ok(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if self.0.parent() == Some(std::env::temp_dir().as_path())
                && self
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("portable-session-{}-", std::process::id()))
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    #[test]
    fn first_run_is_opt_in_and_keeps_old_files_and_secondary_pane() -> Result<()> {
        let f = Fixture::new()?;
        let old = f.old()?;
        let home = f.0.join("AppData/ZSDesk");
        save_profile_location(&home, old.parent())?;
        assert_eq!(default_profile(&home, None), old);
        let profile = default_profile(&home, Some(f.0.join("新版/data")));
        let original = fs::read(&old)?;
        initialize(&profile, &old, || false)?;
        assert!(!profile.exists());
        initialize(&profile, &old, || true)?;
        let mut loaded = load(&profile)?;
        loaded.apply_startup_location();
        assert_eq!(loaded.bookmarks, load(&old)?.bookmarks);
        assert_eq!(loaded.tabs.len(), 2);
        assert!(
            loaded.active_tab().locked && loaded.ui.dual_pane && loaded.ui.thumbnail_folder_sizes
        );
        assert_eq!(
            loaded.active_tab().current().as_path(),
            Some(f.0.join("图片 A").as_path())
        );
        assert_eq!(loaded.secondary_pane.tabs.len(), 1);
        assert_eq!(
            loaded.ui.file_dialog_takeover,
            default_session().ui.file_dialog_takeover
        );
        assert!(loaded.ui.everything_executable.is_none());
        initialize(&profile, &old, || panic!("already initialized"))?;
        assert_eq!(fs::read(old)?, original);
        Ok(())
    }
    #[test]
    fn manual_import_waits_for_restart_and_backs_up_the_last_saved_session() -> Result<()> {
        let f = Fixture::new()?;
        let old = f.old()?;
        let profile = f.0.join("便携/data").join(SESSION);
        assert_eq!(selected_source(&f.0.join("旧版"))?, old);
        assert_eq!(selected_source(old.parent().unwrap())?, old);
        let mut existing = default_session();
        save(&profile, &existing)?;
        assert!(import_candidate(&profile, &profile).is_err());
        stage(&profile, &import_candidate(&old, &profile)?)?;
        assert!(pending(&profile) && stage(&profile, &existing).is_err());
        assert_eq!(load(&profile)?, existing);
        existing.tabs.push(ExplorerTab::new(
            2,
            ShellLocation::Path(f.0.join("最后打开")),
        ));
        existing.next_id = 3;
        save(&profile, &existing)?;
        let before = fs::read(&profile)?;
        commit(&profile)?;
        assert!(!pending(&profile));
        let loaded = load(&profile)?;
        assert_eq!(loaded.bookmarks.len(), 2);
        let backup = fs::read_dir(profile.parent().unwrap())?
            .flatten()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("before-import-")
            })
            .unwrap()
            .path();
        assert_eq!(fs::read(backup.join(SESSION))?, before);
        assert_eq!(
            import_candidate(&selected_source(&backup)?, &profile)?.tabs,
            existing.tabs
        );
        Ok(())
    }
    #[test]
    fn invalid_or_conflicting_import_keeps_current_profile() -> Result<()> {
        let f = Fixture::new()?;
        let profile = f.0.join(SESSION);
        let existing = default_session();
        save(&profile, &existing)?;
        let broken = f.0.join("broken.json");
        fs::write(&broken, b"{")?;
        assert!(import_candidate(&broken, &profile).is_err());
        fs::write(f.0.join("webdav-pending.json"), b"{}")?;
        assert!(stage(&profile, &existing).is_err());
        fs::remove_file(f.0.join("webdav-pending.json"))?;
        fs::write(f.0.join(PENDING), b"{}")?;
        assert!(commit(&profile).is_err());
        assert_eq!(load(&profile)?, existing);
        Ok(())
    }
    #[test]
    fn portable_menu_replaces_unavailable_profile_switches() -> Result<()> {
        let f = Fixture::new()?;
        let profile = f.0.join(SESSION);
        for importing in [false, true] {
            if importing {
                stage(&profile, &default_session())?;
            }
            let mut menu = menus::app_menu(menus::AppMenuState {
                forward_unhandled_windows: false,
                desktop_running: None,
                integration: 0,
                modern_menu_unavailable: false,
            });
            configure_menu(&mut menu, &profile);
            let ids = menu
                .items
                .iter()
                .filter_map(|item| match item {
                    MenuItemSpec::Submenu { menu, .. } => Some(&menu.items),
                    _ => None,
                })
                .flatten()
                .filter_map(|item| match item {
                    MenuItemSpec::Command {
                        command: UiCommand::Custom { id, .. },
                        ..
                    } => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(!ids.contains(&"profile-folder") && !ids.contains(&"profile-default"));
            assert!(ids.contains(&"profile-open") && ids.contains(&"webdav-sync"));
            assert_eq!(ids.contains(&"profile-import-local"), !importing);
            assert_eq!(ids.contains(&"profile-import-folder"), !importing);
            assert_eq!(ids.contains(&"profile-import-cancel"), importing);
        }
        Ok(())
    }
}
