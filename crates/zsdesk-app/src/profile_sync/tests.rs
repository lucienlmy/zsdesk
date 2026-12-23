use super::*;
use zsdesk_core::model::{
    desktop::{Fence, Placement},
    explorer::{BookmarkColor, ExplorerSession, ExplorerTab},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ZSDesk-webdav-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn profile(&self, dir: &str) -> PathBuf {
        self.0.join(dir).join("explorer-session.json")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup(path: &Path) -> Result<()> {
    let mut source = ExplorerSession::default();
    source.ui.ctrl_click_folder_tab = true;
    source.ui.thumbnail_folder_sizes = true;
    source.ui.command_bar.visible = false;
    source.ui.pinned_folders.push(PathBuf::from(r"D:\项目"));
    source.ui.everything_executable = Some(PathBuf::from(r"C:\private\never-copy.exe"));
    source.ui.file_dialog_takeover = true;
    source.ui.forward_while_running = true;
    source.tabs = vec![ExplorerTab::new(
        1,
        ShellLocation::Path(PathBuf::from(r"C:\private\tab")),
    )];
    let mut b = Bookmark::folder(4, "项目 & 设计".into(), None);
    b.category_color = BookmarkColor::Teal;
    source.bookmarks = vec![
        b,
        Bookmark::link(
            5,
            "纹理".into(),
            ShellLocation::Path(PathBuf::from(r"D:\项目\纹理")),
            Some(4),
        ),
    ];
    storage::save(path, &source)?;
    let mut desktop = DesktopConfig::default();
    desktop.settings.icons_hidden_by_zsdesk = true;
    desktop.fences.push(Fence::new(
        7,
        "图纸".to_string(),
        FenceSource::Desktop,
        Placement {
            monitor: "DISPLAY1".into(),
            x: 101,
            y: 44,
            width: 325,
            height: 520,
        },
    ));
    desktop.next_id = 8;
    storage::write_atomic(
        &path.with_file_name("desktop-fences.json"),
        &serde_json::to_vec(&desktop)?,
    )?;
    Ok(())
}
#[test]
fn webdav_restore_preserves_local_integrations_tabs_and_rollback() -> Result<()> {
    let t = Fixture::new();
    let src = t.profile("source");
    let dest = t.profile("destination");
    setup(&src)?;
    let mut current = ExplorerSession::default();
    current.ui.file_dialog_takeover = false;
    current.ui.everything_executable = Some(PathBuf::from(r"Z:\local\Everything.exe"));
    storage::save(&dest, &current)?;
    let original = fs::read(&dest)?;
    let remote = snapshot(&src)?;
    let body = String::from_utf8(remote.encode()?)?;
    assert!(
        !body.contains("private")
            && !body.contains("file_dialog_takeover")
            && !body.contains("forward_while_running")
    );
    assert!(
        !remote
            .desktop
            .as_ref()
            .unwrap()
            .settings
            .icons_hidden_by_zsdesk
    );
    let before = fingerprint(&snapshot(&dest)?.encode()?);
    queue(&dest, Snapshot::decode(body.as_bytes())?, &before)?;
    assert_eq!(fs::read(&dest)?, original);
    assert!(queue(&dest, remote, &before).is_err());
    apply_pending(&dest);
    assert!(!dest.with_file_name(PENDING).exists());
    let after = storage::load(&dest)?;
    assert_eq!(after.bookmarks[0].category_color, BookmarkColor::Teal);
    assert_eq!(after.bookmarks[1].parent_id, Some(4));
    assert!(after.ui.ctrl_click_folder_tab && after.ui.thumbnail_folder_sizes);
    assert!(!after.ui.command_bar.visible);
    assert_eq!(after.ui.pinned_folders, vec![PathBuf::from(r"D:\项目")]);
    assert!(!after.ui.file_dialog_takeover && !after.ui.forward_while_running);
    assert_eq!(
        after.ui.everything_executable,
        current.ui.everything_executable
    );
    assert_eq!(after.tabs, current.tabs);
    let d = snapshot(&dest)?.desktop.unwrap();
    assert_eq!(
        (&d.fences[0].title, d.fences[0].placement.x),
        (&"图纸".to_string(), 101)
    );
    let backup = fs::read_dir(dest.with_file_name(BACKUP))?
        .next()
        .unwrap()?
        .path();
    assert_eq!(fs::read(backup.join("explorer-session.json"))?, original);
    Ok(())
}
#[test]
fn webdav_does_not_overwrite_configuration_edited_after_download() -> Result<()> {
    let t = Fixture::new();
    let src = t.profile("one");
    let dest = t.profile("two");
    setup(&src)?;
    let before = fingerprint(&snapshot(&dest)?.encode()?);
    queue(&dest, snapshot(&src)?, &before)?;
    let mut changed = ExplorerSession::default();
    changed.ui.show_tree = false;
    storage::save(&dest, &changed)?;
    apply_pending(&dest);
    assert_eq!(storage::load(&dest)?, changed);
    assert!(!dest.with_file_name("desktop-fences.json").exists());
    assert!(!dest.with_file_name(PENDING).exists());
    Ok(())
}
#[test]
fn webdav_rejects_executable_settings_cycles_invalid_ids_and_oversized_input() -> Result<()> {
    let t = Fixture::new();
    let p = t.profile("a");
    setup(&p)?;
    let mut data = snapshot(&p)?;
    data.settings["everything_executable"] = Value::String("not allowed".into());
    assert!(data.validate().is_err());
    data.settings = preferences(&ExplorerUi::default())?;
    data.bookmarks[0].parent_id = Some(4);
    assert!(data.validate().is_err());
    data.bookmarks[0].parent_id = None;
    data.desktop.as_mut().unwrap().fences[0].id = u64::MAX;
    assert!(data.validate().is_err());
    assert!(Snapshot::decode(&vec![b' '; LIMIT + 1]).is_err());
    assert!(Snapshot::decode(b"{}").is_err());
    assert!(!load_account(&p)?.enabled);
    Ok(())
}
#[test]
fn webdav_settings_do_not_retain_a_password() -> Result<()> {
    let t = Fixture::new();
    let p = t.profile("b");
    let mut account = Account {
        folder: "https://user:key@server.invalid/share".into(),
        user: "user".into(),
        enabled: true,
    };
    assert!(store_account(&p, &account).is_err());
    account.folder = "https://dav.example.com/folder".to_owned();
    store_account(&p, &account)?;
    let saved: Value = serde_json::from_slice(&fs::read(p.with_file_name(CONFIG))?)?;
    assert_eq!(saved.as_object().unwrap().len(), 3);
    assert!(saved.get("password").is_none());
    Ok(())
}

#[test]
fn webdav_rejects_custom_commands_and_keeps_desktop_ownership_local() -> Result<()> {
    let f = Fixture::new();
    let a = f.profile("left");
    let b = f.profile("right");
    setup(&a)?;
    let mut data = snapshot(&a)?;
    data.settings["command_bar"]["custom"] = serde_json::json!([]);
    assert!(data.validate().is_err());
    let mut data = snapshot(&a)?;
    data.desktop.as_mut().unwrap().settings.organize = true;
    queue(&b, data, &fingerprint(&snapshot(&b)?.encode()?))?;
    restore(&b)?;
    let dest = snapshot(&b)?.desktop.unwrap();
    assert!(!dest.settings.organize);
    assert_eq!(dest.stash.len(), 1);
    assert_eq!(dest.stash[0].title, "图纸");
    Ok(())
}
