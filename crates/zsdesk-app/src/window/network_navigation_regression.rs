//! Real namespace tree clicks on a private desktop. No live SMB server or
//! discovery is required. The two local roots contain only fixture files.
use super::*;
use windows::Win32::UI::Shell::{NSTCRS_VISIBLE, SHCONTF_FOLDERS};

fn network() -> ShellLocation {
    ShellLocation::Shell {
        parsing_name: "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}".into(),
        title: "网络".into(),
        pidl: None,
    }
}

fn click_local_root(runner: &Runner, target: &Path) -> Result<()> {
    let (view, control) = runner
        .slot
        .borrow()
        .as_ref()
        .unwrap()
        .tree
        .as_ref()
        .context("no tree")?
        .menu_control()
        .context("no TreeView")?;
    let item =
        unsafe { zsdesk_windows::shell::shell_item(&ShellLocation::Path(target.to_owned())) }?;
    unsafe {
        control.InsertRoot(
            0,
            &item,
            SHCONTF_FOLDERS.0 as u32,
            NSTCRS_VISIBLE.0 as u32,
            None,
        )
    }?;
    pump(runner.hwnd, 100);
    let node = unsafe {
        SendMessageW(
            view,
            TVM_GETNEXTITEM,
            Some(WPARAM(TVGN_ROOT as usize)),
            None,
        )
    }
    .0;
    ensure!(node != 0, "fixture root did not appear");
    unsafe {
        SendMessageW(view, TVM_ENSUREVISIBLE, None, Some(LPARAM(node)));
    }
    let mut r = RECT::default();
    unsafe {
        std::ptr::write_unaligned((&mut r as *mut RECT).cast::<isize>(), node);
    }
    ensure!(
        unsafe {
            SendMessageW(
                view,
                TVM_GETITEMRECT,
                Some(WPARAM(1)),
                Some(LPARAM((&mut r as *mut RECT) as isize)),
            )
        }
        .0 != 0,
        "missing row bounds"
    );
    let pt = POINT {
        x: r.left + 4,
        y: (r.top + r.bottom) / 2,
    };
    let mut hit = pt;
    unsafe { ClientToScreen(view, &mut hit) }.ok()?;
    let expected=zsdesk_windows::shell::pidl::item_pidl(&item).context("target PIDL")?;
    ensure!(navigation_menu::probe_item(view,&control,hit).as_ref()==Some(&expected),
        "row hit test did not resolve the expected target {}",target.display());
    unsafe { ScreenToClient(runner.hwnd, &mut hit) }.ok()?;
    let top = unsafe {
        ChildWindowFromPointEx(
            runner.hwnd,
            hit,
            CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
        )
    };
    let host = runner
        .slot
        .borrow()
        .as_ref()
        .unwrap()
        .tree
        .as_ref()
        .unwrap()
        .hwnd();
    ensure!(
        top == host || unsafe { IsChild(top, view) }.as_bool(),
        "inactive tree covers the live one: {top:?} / {host:?}"
    );
    let point = LPARAM(((pt.y as u16 as u32) << 16 | pt.x as u16 as u32) as isize);
    unsafe {
        // SysTreeView32 can enter a drag-detection loop on button-down.
        // Both halves of the click must be queued before it handles either.
        PostMessageW(Some(view), WM_LBUTTONDOWN, WPARAM(1), point)?;
        PostMessageW(Some(view), WM_LBUTTONUP, WPARAM(0), point)?;
    }
    pump(runner.hwnd, 150);
    let state = runner.slot.borrow();
    let state = state.as_ref().unwrap();
    ensure!(
        state.queued.is_none(),
        "local click is waiting indefinitely behind the network folder"
    );
    ensure!(
        state.pending.is_some() || state.current_location().as_path() == Some(target),
        "tree click was lost: target={} hwnd={view:?} rect={r:?} selected={:?} status={}",
        target.display(),unsafe{control.GetSelectedItems()}.and_then(|items|unsafe{items.GetItemAt(0)})
            .is_ok_and(|item| zsdesk_windows::shell::pidl::item_pidl(&item).as_ref()==Some(&expected)),state.status
    );
    Ok(())
}

#[test]
#[ignore = "Isolated native namespace clicks, fixture directories only"]
fn native_network_toggle_keeps_tree_clickable() -> Result<()> {
    isolated_navigation("network-toggle", |root| {
        unsafe { OleInitialize(None) }?;
        let _apt = Apartment;
        let runner = create(root)?;
        let first = root.join("本地甲");
        let second = root.join("本地乙");
        fs::create_dir_all(&first)?;
        fs::create_dir_all(&second)?;
        let hold = runner
            .slot
            .borrow()
            .as_ref()
            .unwrap()
            .tree
            .as_ref()
            .unwrap()
            .menu_control()
            .unwrap();
        let old = runner
            .slot
            .borrow()
            .as_ref()
            .unwrap()
            .tree
            .as_ref()
            .unwrap()
            .hwnd();
        for (i, folder) in [&first, &second].into_iter().enumerate() {
            let before = path(&runner);
            runner
                .slot
                .borrow_mut()
                .as_mut()
                .unwrap()
                .apply_interface_choice("navigation-network");
            pump(runner.hwnd, 150);
            let live = runner
                .slot
                .borrow()
                .as_ref()
                .unwrap()
                .tree
                .as_ref()
                .unwrap()
                .hwnd();
            ensure!(
                live == old,
                "network toggle unexpectedly replaced the live tree"
            );
            let roots = unsafe { hold.1.GetRootItems() }?;
            let network_item = unsafe { zsdesk_windows::shell::shell_item(&network()) }?;
            let network_id = zsdesk_windows::shell::pidl::item_pidl(&network_item)
                .context("network identity")?;
            let found = (0..unsafe { roots.GetCount() }?).any(|n| {
                unsafe { roots.GetItemAt(n) }
                    .ok()
                    .and_then(|item| zsdesk_windows::shell::pidl::item_pidl(&item))
                    .is_some_and(|id| id == network_id)
            });
            ensure!(found == (i == 1), "Network root did not follow the setting");
            ensure!(
                path(&runner) == before,
                "a network layout preference triggered navigation"
            );
            click_local_root(&runner, folder)?;
            settled(&runner)?;
            ensure!(
                path(&runner).as_path() == Some(folder.as_path()),
                "wrong folder after toggle {i}"
            );
        }
        runner
            .slot
            .borrow_mut()
            .as_mut()
            .unwrap()
            .rebuild_navigation_tree();
        ensure!(
            !unsafe { IsWindowVisible(old) }.as_bool(),
            "retired tree is still visible during outstanding COM reference"
        );
        drop(hold);
        let third = root.join("重建后");
        fs::create_dir_all(&third)?;
        click_local_root(&runner, &third)?;
        settled(&runner)?;
        ensure!(
            path(&runner).as_path() == Some(third.as_path()),
            "rebuild blocked navigation"
        );
        Ok(serde_json::json!({"toggle":true,"real_clicks":3,"retired_tree_hidden":true}))
    })
}

#[test]
#[ignore = "Simulated NAS errors, no connections to shares"]
fn native_nas_failure_keeps_the_next_navigation_independent() -> Result<()> {
    isolated_navigation("nas-failure", |root| {
        unsafe { OleInitialize(None) }?;
        let _apt = Apartment;
        let runner = create(root)?;
        let before = path(&runner);
        let target = root.join("新位置");
        fs::create_dir_all(&target)?;
        {
            let mut slot = runner.slot.borrow_mut();
            let state = slot.as_mut().unwrap();
            let mut tab = state.session.active_tab().clone();
            tab.navigate(ShellLocation::Path(r"\\nas.invalid\share".into()));
            state.pending = Some(NavigationRequest::new(tab));
            unsafe {
                state.navigation_error(Some(windows::core::Error::from_hresult(
                    windows::core::HRESULT(0x80070035u32 as i32),
                )));
            }
            ensure!(
                state.status.contains("0x80070035"),
                "missing network error code"
            );
            ensure!(
                state.current_location() == &before && state.pending.is_none(),
                "failed NAS changed current folder"
            );
            unsafe {
                state.navigate_to(ShellLocation::Path(target.clone()));
            }
            let source = state.browser_source;
            state.route_browser_message(
                WM_SHELL_NAVIGATION_FAILED,
                WPARAM(source),
                LPARAM(0x7fff_ffff),
            );
            ensure!(
                state.pending.is_some(),
                "obsolete callback cancelled the newer request"
            );
        }
        settled(&runner)?;
        ensure!(
            path(&runner).as_path() == Some(target.as_path()),
            "local open after unavailable NAS failed"
        );
        ensure!(
            runner.slot.borrow().as_ref().unwrap().status.is_empty(),
            "stale red error remained after success"
        );
        Ok(
            serde_json::json!({"injected_hresult":"0x80070035","stale_failure_ignored":true,"connected":false}),
        )
    })
}

#[test]
#[ignore = "Simulated slow Network root and real drive-like local tree click on a private desktop"]
fn native_local_tree_click_supersedes_network_load() -> Result<()> {
    isolated_navigation("network-pending", |root| {
        unsafe { OleInitialize(None) }?;
        let _apt = Apartment;
        let runner = create(root)?;
        let target = root.join("本地文件夹");
        fs::create_dir_all(&target)?;
        let old = {
            let mut state = runner.slot.borrow_mut();
            let state = state.as_mut().unwrap();
            let mut tab = state.session.active_tab().clone();
            tab.navigate(network());
            state.pending = Some(NavigationRequest {
                from_tree: true,
                ..NavigationRequest::new(tab)
            });
            state.browser_source
        };
        click_local_root(&runner, &target)?;
        settled(&runner)?;
        ensure!(
            path(&runner).as_path() == Some(target.as_path()),
            "local tree click was lost"
        );
        ensure!(
            runner.slot.borrow().as_ref().unwrap().browser_source != old,
            "network host still active"
        );
        let late = Box::into_raw(Box::new(network()));
        post(runner.hwnd, WM_SHELL_NAVIGATED, old, late as isize);
        post(runner.hwnd, WM_SHELL_NAVIGATION_FAILED, old, 0);
        pump(runner.hwnd, 150);
        ensure!(
            path(&runner).as_path() == Some(target.as_path()),
            "late network event displaced local view"
        );
        Ok(serde_json::json!({"no_network_access":true,"late_callback_ignored":true}))
    })
}
