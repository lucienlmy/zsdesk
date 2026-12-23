//! Windows Quick access is a Shell collection. A filesystem PIDL and its
//! Quick access child can name the same folder but offer different commands.
use anyhow::{bail, ensure, Context, Result};
use std::{
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{Interface, BSTR},
    Win32::{
        System::{
            Com::{CoCreateInstance, CLSCTX_ALL},
            Variant::VARIANT,
        },
        UI::Shell::{Folder2, FolderItem, FolderItem2, IShellDispatch, Shell},
    },
};
use zsdesk_core::i18n::text as tr;
#[cfg(test)]
use zsdesk_core::model::explorer::ShellLocation;
use zsdesk_windows::shell::{file_transfer, menu::MenuOutcome, pidl};
const ROOT: &str = "shell:::{679F85CB-0220-4080-B29B-5540CC05AAB6}";

struct Member {
    item: FolderItem,
    pinned: bool,
}
fn shell() -> Result<IShellDispatch> {
    Ok(unsafe { CoCreateInstance(&Shell, None, CLSCTX_ALL) }?)
}
fn find(api: &IShellDispatch, path: &Path) -> Result<Option<Member>> {
    let folder = unsafe { api.NameSpace(&VARIANT::from(BSTR::from(ROOT))) }?;
    let items = unsafe { folder.Items() }?;
    let count = unsafe { items.Count() }?;
    ensure!((0..=8192).contains(&count), "{}", tr("快速访问项目过多"));
    for i in 0..count {
        let Ok(item) = (unsafe { items.Item(&VARIANT::from(i)) }) else {
            continue;
        };
        let Ok(name) = (unsafe { item.Path() }) else {
            continue;
        };
        if !crate::explorer_forwarder::same_path(path, Path::new(&name.to_string())) {
            continue;
        }
        let prop = unsafe {
            item.cast::<FolderItem2>()?
                .ExtendedProperty(&BSTR::from("System.Home.IsPinned"))
        }
        .ok();
        let pinned = prop
            .and_then(|v| bool::try_from(&v).ok())
            .or_else(|| {
                let verbs = unsafe { item.Verbs() }.ok()?;
                for offset in 0..unsafe { verbs.Count() }.ok()?.clamp(0, 256) {
                    let Ok(label) =
                        (unsafe { verbs.Item(&VARIANT::from(offset)).and_then(|v| v.Name()) })
                    else {
                        continue;
                    };
                    if let Some(b) = label_state(&label.to_string()) {
                        return Some(b);
                    }
                }
                None
            })
            .context(tr("无法确认该文件夹的固定状态"))?;
        return Ok(Some(Member { item, pinned }));
    }
    Ok(None)
}
fn label_state(text: &str) -> Option<bool> {
    let text = text
        .split('\t')
        .next()?
        .split('(')
        .next()?
        .replace(['&', '“', '”', '"', ' ', '「', '」'], "")
        .to_lowercase();
    match text.as_str() {
        "从快速访问取消固定" | "从快速访问中取消固定" | "unpinfromquickaccess" => {
            Some(true)
        }
        "固定到快速访问" | "pintoquickaccess" => Some(false),
        _ => None,
    }
}

pub(crate) fn target(pidls: &[Vec<u8>]) -> Option<PathBuf> {
    if pidls.len() != 1 {
        return None;
    }
    let item = pidl::item_from_pidl(&pidls[0]).ok()?;
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_LINK, SFGAO_STREAM};
    let flags = unsafe { item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM | SFGAO_LINK) }.ok()?;
    if !flags.contains(SFGAO_FOLDER) || flags.0 & (SFGAO_STREAM.0 | SFGAO_LINK.0) != 0 {
        return None;
    }
    let p = file_transfer::paths_from_pidls(pidls).ok()?.pop()?;
    p.is_absolute().then_some(p)
}

pub(crate) fn pinned(path: &Path) -> Result<bool> {
    Ok(find(&shell()?, path)?.is_some_and(|m| m.pinned))
}

fn wait_for(api: &IShellDispatch, path: &Path, wanted: bool) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
    };
    let end = Instant::now() + Duration::from_millis(1800);
    loop {
        if find(api, path).is_ok_and(|item| item.is_some_and(|m| m.pinned) == wanted) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        for _ in 0..32 {
            let mut msg = MSG::default();
            if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                break;
            }
            if msg.message != WM_QUIT {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
}

// This runs on the isolated menu STA (or a dedicated settings STA).
// Never reinterpret an unavailable verb as Delete or as a toggle.
pub(crate) fn set(path: &Path, wanted: bool) -> Result<()> {
    ensure!(path.is_absolute(), "{}", tr("请选择一个可用的文件夹"));
    let api = shell()?;
    let member = find(&api, path)?;
    if member.as_ref().is_some_and(|m| m.pinned) == wanted {
        return Ok(());
    }
    let item = if wanted {
        let folder =
            unsafe { api.NameSpace(&VARIANT::from(BSTR::from(path.to_string_lossy().as_ref()))) }?;
        unsafe { folder.cast::<Folder2>()?.Self_() }?
    } else {
        member.context(tr("无法确认该文件夹的固定状态"))?.item
    };
    let actual = unsafe { item.Path() }?.to_string();
    ensure!(
        crate::explorer_forwarder::same_path(path, Path::new(&actual)),
        "{}",
        tr("快速访问目标已变化")
    );
    let verb = if wanted { "pintohome" } else { "unpinfromhome" };
    let result = unsafe { item.InvokeVerb(&VARIANT::from(BSTR::from(verb))) };
    if wait_for(&api, path, wanted) {
        return Ok(());
    }
    result?;
    bail!("{}", tr("Windows 未确认快速访问更改，请刷新后重试"))
}
pub(crate) fn execute(pidls: &[Vec<u8>], pin: bool) -> Result<MenuOutcome> {
    let path = target(pidls).context(tr("请选择一个可用的文件夹"))?;
    set(&path, pin)?;
    Ok(MenuOutcome::QuickAccessChanged)
}

// Folder membership, pin flags and order are the only things the sidebar
// needs. Never reinsert the tree root for a thumbnail or unchanged item.
fn fingerprint() -> Result<u64> {
    use std::hash::{Hash, Hasher};
    let api = shell()?;
    let items = unsafe { api.NameSpace(&VARIANT::from(BSTR::from(ROOT)))?.Items() }?;
    let key = BSTR::from("System.Home.IsPinned");
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let count = unsafe { items.Count() }?;
    ensure!((0..=8192).contains(&count), "{}", tr("快速访问项目过多"));
    for i in 0..count {
        let item = unsafe { items.Item(&VARIANT::from(i)) }?;
        if !unsafe { item.IsFolder() }?.as_bool() {
            continue;
        }
        unsafe { item.Path() }?.to_string().hash(&mut hash);
        if let Ok(name) = unsafe { item.Name() } {
            name.to_string().hash(&mut hash);
        }
        unsafe {
            item.cast::<FolderItem2>()
                .and_then(|i| i.ExtendedProperty(&key))
        }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .hash(&mut hash);
    }
    Ok(hash.finish())
}
pub(crate) fn sta<R>(run: impl FnOnce() -> Result<R>) -> Result<R> {
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    unsafe { OleInitialize(None) }?;
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { OleUninitialize() }
        }
    }
    let _a = Apartment;
    run()
}

#[derive(Default)]
pub(crate) struct Refresh {
    previous: Option<u64>,
    pending: Option<(Instant, std::sync::mpsc::Receiver<Option<u64>>)>,
    dirty: bool,
    failed: bool,
    #[cfg(test)]
    completed: usize,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
}
impl Refresh {
    #[cfg(test)]
    pub(crate) fn completed(&self) -> usize {
        self.completed
    }
    pub fn request(&mut self) {
        if self.pending.is_some() {
            self.dirty = true;
            return;
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if thread::Builder::new()
            .name("zsdesk-quick-change".into())
            .spawn(move || {
                let _ = tx.send(sta(fingerprint).ok());
            })
            .is_ok()
        {
            self.pending = Some((Instant::now(), rx));
        }
    }
    fn accept(&mut self, value: Option<u64>) -> bool {
        match value {
            Some(stamp) => {
                self.failed = false;
                self.previous.replace(stamp) != Some(stamp)
            }
            None => !std::mem::replace(&mut self.failed, true),
        }
    }
    pub fn poll(&mut self) -> (bool, bool) {
        let Some((start, rx)) = &self.pending else {
            return (false, false);
        };
        let value = match rx.try_recv() {
            Ok(value) => value,
            Err(std::sync::mpsc::TryRecvError::Empty)
                if start.elapsed() < Duration::from_secs(8) =>
            {
                return (false, true)
            }
            Err(_) => None,
        };
        self.pending = None;
        if std::mem::take(&mut self.dirty) {
            self.request();
        }
        let changed = self.accept(value);
        #[cfg(test)]
        {
            self.completed += 1;
            self.rebuilds += usize::from(changed);
        }
        (changed, self.pending.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HWND;
    use zsdesk_windows::shell::menu::ShellMenu;
    #[test]
    fn repeated_notifications_do_not_rebuild_the_sidebar() {
        let mut gate = Refresh::default();
        assert!(gate.accept(Some(15)));
        for _ in 0..10000 {
            assert!(!gate.accept(Some(15)));
        }
        assert!(gate.accept(Some(26)));
        assert!(gate.accept(None));
        assert!(!gate.accept(None));
        assert!(!gate.accept(Some(26)));
    }
    #[test]
    fn pin_labels_never_choose_delete_or_unrelated_targets() {
        assert_eq!(label_state("从“快速访问”取消固定(&Q)"), Some(true));
        assert_eq!(label_state("Pin to Quick access"), Some(false));
        for label in [
            "从快速访问中删除",
            "删除",
            "固定到开始",
            "Pin to taskbar",
            "remove from recent",
        ] {
            assert_eq!(label_state(label), None);
        }
    }
    #[test]
    #[ignore = "Explicitly authorized round trip on a new, empty test directory only."]
    fn native_quick_pin_roundtrip() -> Result<()> {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        ensure!(
            std::env::var("ZSDESK_ALLOW_FIXTURE_PIN").as_deref() == Ok("empty-directory-only"),
            "explicit test opt-in required"
        );
        unsafe { OleInitialize(None) }?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { OleUninitialize() };
            }
        }
        let _a = Apartment;
        let root =
            PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("test root")?);
        ensure!(root.is_absolute() && root.is_dir(), "isolated root");
        let folder = root.join(format!("ZSDesk-QuickAccess-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        ensure!(
            std::fs::read_dir(&folder)?.next().is_none() && !pinned(&folder)?,
            "test folder not empty or previously pinned"
        );
        struct Guard(PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                if pinned(&self.0).unwrap_or(true) {
                    let _ = set(&self.0, false);
                }
                if matches!(pinned(&self.0), Ok(false)) {
                    let _ = std::fs::remove_dir(&self.0);
                }
            }
        }
        let guard = Guard(folder.clone());
        let id = pidl::location_pidl(&ShellLocation::Path(folder.clone())).context("test PIDL")?;
        let ids = vec![id];
        ensure!(target(&ids).as_ref() == Some(&folder), "wrong identity");
        for wanted in [true, false] {
            let menu = ShellMenu::for_items(HWND::default(), &ids)?;
            menu.populate(false, false)?;
            menu.file_manager_commands_with_pin(
                true,
                false,
                &Default::default(),
                Some(pinned(&folder)?),
            )?;
            use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};
            let verbs = (0..unsafe { GetMenuItemCount(Some(menu.hmenu())) })
                .filter_map(|i| menu.verb(unsafe { GetMenuItemID(menu.hmenu(), i) }))
                .filter(|v| v.contains("home") || v.contains("frequent"))
                .collect::<Vec<_>>();
            println!("Before change: {verbs:?}");
            let expected = if wanted { "pintohome" } else { "unpinfromhome" };
            ensure!(
                verbs
                    .iter()
                    .filter(|v| matches!(v.as_str(), "pintohome" | "unpinfromhome"))
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    == [expected],
                "incorrect Quick access menu"
            );
            execute(&ids, wanted)?;
            ensure!(pinned(&folder)? == wanted, "wrong pin state");
            println!("Confirmed pinned={wanted}");
        }
        drop(guard);
        ensure!(!folder.exists(), "fixture cleanup failed");
        Ok(())
    }
}
