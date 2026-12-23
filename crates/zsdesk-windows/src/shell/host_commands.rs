//! Normalize file-manager commands across the public and system menus.
//! Extension entries retain their original Shell IDs.
use super::*;
use windows::Win32::UI::WindowsAndMessaging::{InsertMenuW, MF_STRING};
pub(super) const TAB: u32 = APP_FIRST + 0x0f01;
pub(super) const WINDOW: u32 = TAB + 1;
pub(super) const START: u32 = TAB + 2;
pub(super) const TASKBAR: u32 = TAB + 3;
const LOCAL_PIN:u32=TAB+4;
const MARK_COLOR:u32=TAB+5;
const QUICK_PIN:u32=TAB+6;
const QUICK_UNPIN:u32=TAB+7;
pub(super) fn action(id: u32) -> Option<MenuOutcome> {
    Some(match id {
        TAB => MenuOutcome::NewTabHere,
        WINDOW => MenuOutcome::NewWindowHere,
        START => MenuOutcome::PinInExplorer,
        TASKBAR => MenuOutcome::PinTaskbar,
        LOCAL_PIN=>MenuOutcome::ToggleFolderPin,
        MARK_COLOR=>MenuOutcome::MarkColor,
        QUICK_PIN=>MenuOutcome::PinQuickAccess,
        QUICK_UNPIN=>MenuOutcome::UnpinQuickAccess,
        _ => return None,
    })
}
pub(super) fn canonical(id: u32) -> Option<&'static str> {
    Some(match id {
        TAB => "opennewtab",
        WINDOW => "opennewwindow",
        START => "pintostartscreen",
        TASKBAR => "taskbarpin",
        LOCAL_PIN=>"zsdesk-folder-pin",
        MARK_COLOR=>"zsdesk-color",
        QUICK_PIN=>"pintohome",
        QUICK_UNPIN=>"unpinfromhome",
        _ => return None,
    })
}
pub(super) fn verb_action(verb: &str) -> Option<MenuOutcome> {
    Some(match verb.to_ascii_lowercase().as_str() {
        "opennewtab" | "openinnewtab" | "windows.openinnewtab" => MenuOutcome::NewTabHere,
        "opennewwindow" | "openinnewwindow" | "windows.openinnewwindow" => {
            MenuOutcome::NewWindowHere
        }
        "pintostartscreen" | "pintostart" | "windows.pintostartscreen" => {
            MenuOutcome::PinInExplorer
        }
        "taskbarpin" | "pintotaskbar" | "windows.pintotaskbar" => MenuOutcome::PinTaskbar,
        _ => return None,
    })
}
pub(super) fn normalize(
    menu: &ShellMenu,
    folder: bool,
    exe: bool,
    options: &ContextMenuOptions,
    pinned: Option<bool>,
) -> Result<()> {
    if menu.background || menu.recycle_bin || menu.recycle_contents || (!folder && !exe) {
        return Ok(());
    }
    let mut have = [false; 8];
    let mut insert = 0;
    let count = unsafe { GetMenuItemCount(Some(menu.hmenu)) }.max(0);
    for i in (0..count).rev() {
        let id = unsafe { GetMenuItemID(menu.hmenu, i) };
        if !ShellMenu::is_shell_id(id) {
            continue;
        }
        let Some(verb) = menu.verb(id) else {
            continue;
        };
        let v = verb.to_ascii_lowercase();
        // The normal folder menu can report "pintohome" even for a pinned
        // item. Use one explicit action based on the collection's real state.
        if folder && pinned.is_some() && matches!(v.as_str(),"pintohome"|"unpinfromhome"|"windows.pintohome"|"windows.unpinfromhome") {
            unsafe { DeleteMenu(menu.hmenu, i as u32, MF_BYPOSITION) }?;
            continue;
        }
        if exe
            && matches!(
                v.as_str(),
                "paste" | "windows.paste" | "pastelink" | "windows.pastelink"
            )
        {
            unsafe { DeleteMenu(menu.hmenu, i as u32, MF_BYPOSITION) }?;
            continue;
        }
        if v == "open" {
            insert = i as u32 + 1;
        }
        if let Some(action) = verb_action(&v) {
            match action {
                MenuOutcome::NewTabHere => have[0] = true,
                MenuOutcome::NewWindowHere => have[1] = true,
                MenuOutcome::PinInExplorer => have[2] = true,
                MenuOutcome::PinTaskbar => have[3] = true,
                _ => {}
            }
        }
        if matches!(v.as_str(), "unpinfromstart" | "unpinfromstartscreen") {
            have[2] = true;
        }
        if matches!(v.as_str(), "taskbarunpin" | "unpinfromtaskbar") {
            have[3] = true;
        }
    }
    for (i, (id, label, enabled)) in [
        (TAB, "在新标签页中打开", folder),
        (WINDOW, "在新窗口中打开", folder),
        (START, "固定到“开始”", folder || exe),
        (TASKBAR, "固定到任务栏…", exe),
        (LOCAL_PIN,if options.pin_folder==Some(true){"取消置顶文件夹"}else{"置顶文件夹"},folder&&options.pin_folder.is_some()),
        (MARK_COLOR,"设置颜色标签…",folder&&options.mark_color),
        (QUICK_PIN,"固定到快速访问",folder&&pinned==Some(false)),
        (QUICK_UNPIN,"从快速访问取消固定",folder&&pinned==Some(true)),
    ]
    .into_iter()
    .enumerate()
    {
        if !enabled || have[i] || !common_command_visible(options, canonical(id).unwrap(), label) {
            continue;
        }
        let caption = zsdesk_core::i18n::wide(label);
        unsafe {
            InsertMenuW(
                menu.hmenu,
                insert,
                MF_BYPOSITION | MF_STRING,
                id as usize,
                PCWSTR(caption.as_ptr()),
            )
        }?;
        menu.file_host_mask
            .set(menu.file_host_mask.get() | (1 << i));
        insert += 1;
    }
    trim_separators(menu.hmenu);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_target_menu_intents_do_not_invoke_unrelated_providers() {
        for id in TAB..=TASKBAR {
            assert_eq!(verb_action(canonical(id).unwrap()), action(id));
        }
        assert_eq!(verb_action("open"), None);
        assert_eq!(verb_action("taskbarunpin"), None);
        assert_eq!(verb_action("unpinfromstart"), None);
        assert_eq!(
            verb_action("Windows.OpenInNewTab"),
            Some(MenuOutcome::NewTabHere)
        );
    }
}

#[test]
#[ignore = "Read-only menu model for the test executable and a temporary physical folder"]
fn native_physical_folder_and_exe_menu_shapes() -> anyhow::Result<()> {
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    unsafe {
        OleInitialize(None)?;
    }
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe {
                OleUninitialize();
            }
        }
    }
    let _com = Com;
    let p = std::env::temp_dir().join("menu-fixture-76");
    std::fs::create_dir_all(&p)?;
    for (path, is_dir) in [(p, true), (std::env::current_exe()?, false)] {
        let id = super::super::pidl::location_pidl(
            &zsdesk_core::model::explorer::ShellLocation::Path(path),
        )
        .unwrap();
        for compact in [true, false] {
            let ctx = if compact {
                ShellMenu::for_compact_selection(
                    HWND::default(),
                    &[id.clone()],
                    Box::new(|| {
                        Err(windows::core::Error::from_hresult(
                            windows::Win32::Foundation::E_FAIL,
                        ))
                    }),
                )?
                .unwrap()
            } else {
                ShellMenu::for_items(HWND::default(), &[id.clone()])?
            };
            ctx.populate(true, false)?;
            let options=ContextMenuOptions{pin_folder:Some(false),mark_color:true,..Default::default()};
            ctx.file_manager_commands(is_dir,!is_dir,&options)?;
            let verbs = (0..unsafe { GetMenuItemCount(Some(ctx.hmenu())) })
                .filter_map(|i| ctx.verb(unsafe { GetMenuItemID(ctx.hmenu(), i) }))
                .map(|s| s.to_ascii_lowercase())
                .collect::<Vec<_>>();
            let has = |s: &str| verbs.iter().any(|v| v == s);
            anyhow::ensure!(has("zsdesk-folder-pin")==is_dir && has("zsdesk-color")==is_dir,"folder marks missing or shown for an exe");
            if is_dir {
                anyhow::ensure!(
                    has("opennewtab") && has("opennewwindow"),
                    "folder openings missing"
                );
            } else {
                anyhow::ensure!(
                    has("taskbarpin") || has("taskbarunpin"),
                    "taskbar entry missing"
                );
                anyhow::ensure!(!has("paste") && !has("windows.paste"), "unexpected paste");
            }
            println!(
                "folder={is_dir} compact={compact} total={} checked",
                verbs.len()
            );
        }
    }
    Ok(())
}
