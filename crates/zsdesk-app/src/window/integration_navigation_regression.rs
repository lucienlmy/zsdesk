//! Side-button navigation and Listary's read-only folder contract on an unswitched desktop.
use super::*;
#[path="network_navigation_regression.rs"]
mod network_navigation;
use anyhow::ensure;
use std::{ffi::c_void, fs, path::Path, ptr, thread, time::{Duration, Instant}};
use windows::Win32::System::SystemServices::{APPCOMMAND_BROWSER_BACKWARD, APPCOMMAND_BROWSER_FORWARD};

#[link(name="user32")] unsafe extern "system" {
    fn CreateDesktopW(name:*const u16,device:*const u16,mode:*const c_void,flags:u32,access:u32,attributes:*const c_void)->*mut c_void;
    fn SetThreadDesktop(desktop:*mut c_void)->i32;
    fn CloseDesktop(desktop:*mut c_void)->i32;
}
struct Apartment;
impl Drop for Apartment { fn drop(&mut self) { unsafe { OleUninitialize(); } } }
struct Runner { hwnd: HWND, slot: Box<Slot> }
impl Drop for Runner { fn drop(&mut self) { let _ = unsafe { DestroyWindow(self.hwnd) }; } }

fn pump(owner: HWND, milliseconds:u64) {
    let end=Instant::now()+Duration::from_millis(milliseconds);
    while Instant::now()<end {
        for _ in 0..256 {
            let mut message=MSG::default();
            if !unsafe { PeekMessageW(&mut message,None,0,0,PM_REMOVE) }.as_bool() { break; }
            if message.message==WM_QUIT || mouse_navigation::pre_translate(owner,&message) { continue; }
            unsafe { let _=TranslateMessage(&message);DispatchMessageW(&message); }
        }
        thread::sleep(Duration::from_millis(2));
    }
}
fn settled(runner:&Runner)->Result<()> {
    let end=Instant::now()+Duration::from_secs(12);
    loop {
        pump(runner.hwnd,25);
        let state=runner.slot.borrow();let state=state.as_ref().context("window closed")?;
        if state.pending.is_none() && state.queued.is_none() && state.shown_tab==Some(state.session.active_tab().id) { return Ok(()); }
        ensure!(Instant::now()<end,"navigation timed out: pending={} queued={} shown={:?} expected={} role_bin={} status={}",
            state.pending.is_some(), state.queued.is_some(), state.shown_tab, state.session.active_tab().id,
            state.browser_role == BrowserRole::RecycleBin, state.status);
    }
}
fn create(output:&Path)->Result<Runner> {
    unsafe { InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize:size_of::<INITCOMMONCONTROLSEX>()as u32,dwICC:ICC_STANDARD_CLASSES|ICC_BAR_CLASSES }) }.ok()?;
    let folder=output.join("第一层 中文");fs::create_dir_all(&folder)?;
    let mut session=storage::default_session();session.tabs=vec![ExplorerTab::new(1,ShellLocation::Path(folder))];session.active_tab=0;session.next_id=2;
    session.ui.show_preview=false;
    let slot=Box::new(RefCell::new(Some(WindowState::new(session,output.join("profile/explorer-session.json"),None,false))));
    let instance=HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let class=windows::core::w!("ZSDesk.Native.Explorer");
    unsafe { RegisterClassW(&WNDCLASSW { hInstance:instance,lpfnWndProc:Some(window_proc),lpszClassName:class,..Default::default() }); }
    let hwnd=unsafe { CreateWindowExW(WS_EX_NOACTIVATE,class,windows::core::w!("Navigation integration regression"),
        WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,100,100,1040,720,None,None,Some(instance),Some((&*slot as *const Slot).cast()))? };
    let runner=Runner { hwnd,slot };
    unsafe { runner.slot.borrow_mut().as_mut().unwrap().create(hwnd)?;let _=ShowWindow(hwnd,SW_SHOWNOACTIVATE); }
    settled(&runner)?;Ok(runner)
}
fn path(runner:&Runner)->ShellLocation { runner.slot.borrow().as_ref().unwrap().current_location().clone() }
fn view(runner:&Runner)->Result<HWND> { runner.slot.borrow().as_ref().unwrap().browser.as_ref().and_then(|browser|browser.view_window()).context("native view") }
fn folder_text(owner:HWND)->Result<String> {
    let endpoint=unsafe { FindWindowExW(Some(owner),None,listary::CLASS,None)? };
    let mut buffer=vec![0u16;32768];let mut copied=0;
    ensure!(unsafe { SendMessageTimeoutW(endpoint,WM_GETTEXT,WPARAM(buffer.len()),LPARAM(buffer.as_mut_ptr()as isize),SMTO_ABORTIFHUNG,500,Some(&mut copied)) }.0!=0,"folder endpoint timeout");
    ensure!(copied<buffer.len(),"folder endpoint length invalid");Ok(String::from_utf16_lossy(&buffer[..copied]))
}
fn go(runner:&Runner,destination:&Path)->Result<()> {
    unsafe { runner.slot.borrow_mut().as_mut().unwrap().navigate_to(ShellLocation::Path(destination.into())); }
    ensure!(folder_text(runner.hwnd)?.is_empty(),"pending navigation exposed an old directory");
    settled(runner)?;Ok(())
}
fn pointer(owner:HWND,target:HWND,button:u16) {
    for message in [WM_XBUTTONDOWN,WM_XBUTTONUP] {
        let value=MSG { hwnd:target,message,wParam:WPARAM((button as usize)<<16),lParam:LPARAM(0),..Default::default() };
        assert!(mouse_navigation::pre_translate(owner,&value),"side button was not consumed");
    }
}
fn app(owner:HWND,source:HWND,back:bool) {
    let code=if back { APPCOMMAND_BROWSER_BACKWARD.0 } else { APPCOMMAND_BROWSER_FORWARD.0 };
    let handled=unsafe { SendMessageW(owner,WM_APPCOMMAND,Some(WPARAM(source.0 as usize)),Some(LPARAM(((code|0x8000)<<16)as isize))) };
    assert_eq!(handled.0,1,"synchronous app command was not consumed");
}

fn bookmark_and_address_navigation(runner: &Runner, output: &Path) -> Result<()> {
    use windows::{core::Interface, Win32::{System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER},
        UI::Shell::{IShellLinkW, ShellLink}}};
    use zsdesk_core::model::explorer::Bookmark;
    let target = output.join("收藏目标 中文");
    fs::create_dir_all(&target)?;
    let shortcut = output.join("收藏夹快捷方式.lnk");
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
    unsafe {
        link.SetPath(PCWSTR(wide(&target.to_string_lossy()).as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(wide(&shortcut.to_string_lossy()).as_ptr()), true)?;
    }
    let original = path(runner);
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        let initial = storage::load(&state.config_path)?;
        ensure!(initial.tabs.len()==1 && initial.current_location()==&original,
            "first completed navigation must persist the real tab before preference changes");
        state.session.bookmarks = vec![Bookmark::link(90, "收藏目标".into(), ShellLocation::Path(shortcut), None)];
        state.session.ui.show_bookmarks = true;
        unsafe { state.rebuild_bookmarks(); state.open_bookmark(0, false); }
    }
    settled(runner)?;
    ensure!(path(runner) == ShellLocation::Path(target.clone()), "folder link did not navigate inside the window");
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        ensure!(state.session.tabs.len() == 1, "default bookmark unexpectedly created a tab");
        if let Some(tree) = &state.tree {
            let original_tree = tree.hwnd();
            tree.refresh_quick_access()?;
            // Native refresh may synthesize a click on the neighbouring root.
            // Such a message used to open This PC after the following Back.
            let mut extra=MSG::default();
            ensure!(!unsafe{PeekMessageW(&mut extra,Some(runner.hwnd),WM_TREE_NAVIGATE,WM_TREE_NAVIGATE,PM_NOREMOVE)}.as_bool(),
                "refreshing Quick access posted a folder open request");
            ensure!(tree.hwnd() == original_tree && unsafe { IsWindow(Some(original_tree)) }.as_bool(),
                "quick access refresh replaced the rest of the navigation tree");
        }
        let crumb = state.crumb_slots.iter().rev().find(|s| matches!(s.part, CrumbPart::Crumb(_)))
            .context("no address segment")?.rect;
        let point = POINT { x: crumb.x + crumb.width / 2, y: crumb.y + crumb.height / 2 };
        state.mouse_down(point);
        ensure!(state.take_address_drag(point).is_none(), "click triggered a drag");
        let drag = state.take_address_drag(POINT { x: point.x - 150, y: point.y + 45 });
        ensure!(drag == Some(ShellLocation::Path(target.clone())), "drag did not keep pressed segment");
        ensure!(state.pressed.is_none() && state.address_press.is_none(), "drag retained the click");
        let _ = unsafe { ReleaseCapture() };
        let icon = POINT { x: state.layout.address.x + state.s(14), y: point.y };
        ensure!(state.arm_address_drag(icon), "folder icon not draggable");
        if let Some(arrow) = state.crumb_slots.iter().find(|s| matches!(s.part, CrumbPart::Chevron(_))) {
            let p = POINT { x: arrow.rect.x + 1, y: point.y };
            ensure!(!state.arm_address_drag(p), "chevron started a drag");
        }
        state.address_press = None;
        state.apply_interface_choice("open-folders-new-tab");
        ensure!(storage::load(&state.config_path)?.ui.open_folders_in_new_tab, "tab setting not saved");
        unsafe { state.travel(true); }
    }
    settled(runner)?;
    {
        let slot = runner.slot.borrow();
        let session = &slot.as_ref().unwrap().session;
        ensure!(session.tabs.len()==1 && session.active_tab==0 && session.current_location()==&original,
            "history did not stay in the original tab: {} tabs, active index {}", session.tabs.len(), session.active_tab);
    }
    unsafe { runner.slot.borrow_mut().as_mut().unwrap().open_bookmark(0, false); }
    settled(runner)?;
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        ensure!(state.session.tabs.len() == 2 && state.session.tabs[0].current() == &original
            && state.current_location() == &ShellLocation::Path(target), "bookmark did not create one new tab");
        unsafe { state.go_up(); }
    }
    settled(runner)?;
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        ensure!(state.session.tabs.len() == 2 && state.current_location().as_path() == Some(output), "Up created a tab");
        state.apply_interface_choice("open-folders-new-tab");
        unsafe { state.close_tab(1); }
    }
    settled(runner)?;
    ensure!(path(runner) == original, "failed to restore original tab");
    Ok(())
}

fn verify_source_modes_and_selection(output: &Path) -> Result<()> {
    use zsdesk_core::model::explorer::{Bookmark, ColorScheme};
    fs::create_dir_all(output)?;
    let runner = create(output)?;
    let first = path(&runner);
    let second = output.join("收藏测试");
    let third = output.join("树测试");
    for dir in [&second,&third] { fs::create_dir_all(dir)?; }
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        state.session.bookmarks = vec![Bookmark::link(1, "target".into(), ShellLocation::Path(second.clone()), None)];
        state.session.ui.show_bookmarks = true;
        unsafe { state.rebuild_bookmarks(); }
        for id in ["open-in-tab-tree","open-in-tab-bookmarks","navigation-spacing-relaxed","navigation-style-modern"] {
            state.apply_interface_choice(id);
        }
        unsafe { state.open_bookmark(0, false); }
    }
    settled(&runner)?;
    ensure!(path(&runner).as_path()==Some(second.as_path()), "bookmark did not open");
    let opened = |count| runner.slot.borrow().as_ref().unwrap().session.tabs.len() == count;
    ensure!(opened(2), "bookmark default did not open a new tab");
    let tree = Box::into_raw(Box::new(ShellLocation::Path(third.clone())));
    unsafe { SendMessageW(runner.hwnd, WM_TREE_NAVIGATE, None, Some(LPARAM(tree as isize))); }
    settled(&runner)?;
    ensure!(opened(3) && path(&runner).as_path()==Some(third.as_path()), "tree default did not open a new tab");
    unsafe{runner.slot.borrow_mut().as_mut().unwrap().open_bookmark(0,false);}
    settled(&runner)?;
    ensure!(opened(3) && path(&runner).as_path()==Some(second.as_path()), "duplicate bookmark was not reused");
    unsafe{runner.slot.borrow_mut().as_mut().unwrap().open_folder(ShellLocation::Path(third.clone()),FolderSource::Tree);}
    settled(&runner)?;
    ensure!(opened(3) && path(&runner).as_path()==Some(third.as_path()),"duplicate tree target was not reused");
    for (source,location) in [(FolderSource::Files,first.clone()),(FolderSource::AddressMenu,ShellLocation::Path(second.clone()))] {
        unsafe { runner.slot.borrow_mut().as_mut().unwrap().open_folder(location.clone(), source); }
        settled(&runner)?;
        ensure!(opened(3) && path(&runner)==location, "other sources did not stay in the current tab");
    }
    for scheme in [ColorScheme::System,ColorScheme::Light,ColorScheme::Dark] {
        let edit = {
            let mut slot = runner.slot.borrow_mut();
            let state = slot.as_mut().unwrap();
            state.session.ui.appearance.color_scheme = scheme;
            state.apply_theme();
            unsafe { state.focus_address(); }
            // Force the exact idle-timer path while the palette is changing.
            // The 1200 ms timer otherwise races only the last test case.
            state.poll_folder_sizes();
            state.address_edit
        };
        pump(runner.hwnd, 40);
        ensure!(unsafe { GetFocus() } == edit, "address edit did not receive focus");
        let text = navigation::window_text(edit);
        for (start, end) in [(0, -1), (2, 13), (4,4)] {
            unsafe { SendMessageW(edit, EM_SETSEL, Some(WPARAM(start)), Some(LPARAM(end))); }
            let original = unsafe { SendMessageW(edit, EM_GETSEL, None, None) };
            let mut rect = RECT::default();
            unsafe { GetClientRect(edit, &mut rect) }?;
            let surface = Surface::new(rect.right,rect.bottom).context("selection DIB")?;
            unsafe {
                SendMessageW(edit, WM_PRINTCLIENT, Some(WPARAM(surface.dc.0 as usize)),
                    Some(LPARAM((PRF_ERASEBKGND|PRF_CLIENT) as isize)));
                let _ = windows::Win32::Graphics::Gdi::GdiFlush();
            }
            let pixels = unsafe { std::slice::from_raw_parts(surface.bits, surface.pixel_bytes() as usize) };
            let dark = runner.slot.borrow().as_ref().unwrap().dark;
            if start as isize==end {
                let mut ink=0;
                for p in pixels.chunks_exact(4) {
                    ensure!(p[3]==255,"unselected address edit was transparent");
                    if if dark{p[..3].iter().all(|v|*v>180)}else{p[..3].iter().all(|v|*v<90)}{ink+=1;}
                }
                ensure!(ink>8 && original==unsafe{SendMessageW(edit,EM_GETSEL,None,None)},"unreadable collapsed address in {scheme:?}");
                continue;
            }
            let fill = if dark { [255,207,145] } else {
                use windows::Win32::Graphics::Gdi::{GetSysColor,COLOR_HIGHLIGHT};
                let [r,g,b,_]=unsafe{GetSysColor(COLOR_HIGHLIGHT)}.to_le_bytes();[b,g,r]
            };
            let mut ink = 0;
            let mut tinted = 0;
            for row in pixels.chunks_exact(rect.right as usize*4) {
                let Some(left) = row.chunks_exact(4).position(|p|p[..3]==fill) else {continue;};
                let right = row.chunks_exact(4).rposition(|p|p[..3]==fill).unwrap();
                for p in row[left*4..(right+1)*4].chunks_exact(4) {
                    if p[..3]==fill { tinted+=1; }
                    if if dark {p[..3].iter().all(|v|*v<80)} else {p[..3].iter().all(|v|*v>205)} {ink+=1;}
                    ensure!(p[3]==255, "selection transparency leaked into the DWM frame");
                }
            }
            println!("address contrast={scheme:?}, {start}..{end}, background={tinted}, text={ink}");
            ensure!(tinted>150 && ink>6, "no readable selection in {scheme:?}");
            ensure!(original==unsafe { SendMessageW(edit,EM_GETSEL,None,None) } && navigation::window_text(edit)==text,
                "selection painting changed the address");
        }
        runner.slot.borrow_mut().as_mut().unwrap().end_address_edit();
        let search=runner.slot.borrow().as_ref().unwrap().search_edit;
        let original=navigation::window_text(search);
        unsafe{let _=SetFocus(Some(search));SetWindowTextW(search,PCWSTR(wide("文件搜索 123 ABC").as_ptr()))?;}
        for (focus,select) in [(true,true),(true,false),(false,false)]{
            unsafe{
                SendMessageW(search,EM_SETSEL,Some(WPARAM(0)),Some(LPARAM(if select{-1}else{0})));
                if !focus{let _=SetFocus(Some(runner.hwnd));}
            }
            let mut rect=RECT::default();unsafe{GetClientRect(search,&mut rect)}?;
            let surface=Surface::new(rect.right,rect.bottom).context("search DIB")?;
            unsafe{
                SendMessageW(search,WM_PRINTCLIENT,Some(WPARAM(surface.dc.0 as usize)),Some(LPARAM((PRF_CLIENT|PRF_ERASEBKGND)as isize)));
                let _=windows::Win32::Graphics::Gdi::GdiFlush();
            }
            let pixels=unsafe{std::slice::from_raw_parts(surface.bits,surface.pixel_bytes()as usize)};
            let bg=&pixels[..3];
            let mut contrast=0;
            for p in pixels.chunks_exact(4){
                ensure!(p[3]==255,"search alpha leak, {scheme:?}, focus={focus}");
                if p[..3].iter().zip(bg).map(|(a,b)|u32::from(a.abs_diff(*b))).sum::<u32>()>300{contrast+=1;}
            }
            ensure!(contrast>12 && navigation::window_text(search)=="文件搜索 123 ABC","unreadable search, {scheme:?} focus={focus}");
            println!("search {scheme:?}: focus={focus}, selection={select}, contrasting pixels={contrast}");
        }
        unsafe{SetWindowTextW(search,PCWSTR(wide(&original).as_ptr()))?;let _=KillTimer(Some(runner.hwnd),TIMER_SEARCH);}
    }
    Ok(())
}

fn verify_bin_release(output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    let runner = create(output).context("create bin fixture")?;
    let active = path(&runner);
    runner.slot.borrow_mut().as_mut().unwrap().toggle_dual_pane();
    let ready = || -> Result<()> {
        let deadline = Instant::now()+Duration::from_secs(8);
        loop {
            pump(runner.hwnd,25);
            let slot = runner.slot.borrow();
            let state = slot.as_ref().unwrap();
            if state.other_pane.browser.as_ref().and_then(ExplorerBrowserHost::settled_item_count).is_some() && state.pending.is_none() { return Ok(()); }
            ensure!(Instant::now()<deadline, "second pane did not settle");
        }
    };
    ready()?;
    {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        state.activate_pane(true);
        // GetViewFlags is cached on first browse. Use a fresh host so the
        // filter is present before Shell can enumerate any Recycle Bin rows.
        state.session.active_tab_mut().replace_current(ShellLocation::Shell {
            parsing_name:"shell:RecycleBinFolder".into(), title:"回收站".into(), pidl:None,
        });
        state.reset_browser_host()?;
        unsafe { state.navigate_current(); }
    }
    settled(&runner).context("navigate right pane to bin")?;
    pump(runner.hwnd,150);
    let (retired, left, old_view) = {
        let mut slot = runner.slot.borrow_mut();
        let state = slot.as_mut().unwrap();
        state.activate_pane(true);
        let role = state.browser_role == BrowserRole::RecycleBin;
        let count = state.browser.as_ref().unwrap().settled_item_count();
        ensure!(role && count==Some(0), "expected an empty bin: role={role}, ready={}, empty={}",
            count.is_some(), count==Some(0));
        let old_view = state.view_hwnd;
        // Model the previous nonempty observation without touching any deleted files.
        state.bin_contents.observe(Some(200_000));
        state.surface = Some(Surface::new(1024, 1024).context("fixture graphics")?);
        let retired = state.browser_source;
        state.activate_pane(false);
        let left = state.browser_source;
        state.poll_empty_bins();
        ensure!(state.other_source()==retired, "released on a transient zero");
        state.poll_empty_bins();
        ensure!(state.other_source()!=retired && state.browser_source==left && !state.active_pane_right, "retired the wrong pane");
        ensure!(state.surface.is_none(), "empty bin retained its backing surface");
        (retired,left,old_view)
    };
    ready()?;
    let mut slot=runner.slot.borrow_mut();
    let state=slot.as_mut().unwrap();
    let fresh = state.other_source();
    ensure!(!unsafe{IsWindow(Some(old_view))}.as_bool(), "old bin view remained alive");
    for _ in 0..3 { state.poll_empty_bins(); }
    ensure!(state.other_source()==fresh && state.browser_source==left && state.current_location()==&active, "empty bin rebuilt repeatedly");
    println!("bin-release old={retired} replacement={fresh} untouched={left}");
    Ok(())
}

fn run(output:&Path)->Result<serde_json::Value> {
    unsafe { OleInitialize(None)?; }let _apartment=Apartment;
    let runner=create(output)?;
    bookmark_and_address_navigation(&runner, output)?;
    let first=output.join("第一层 中文");let second=output.join("second folder");let third=output.join("third");
    for directory in [&second,&third] { fs::create_dir_all(directory)?; }
    ensure!(folder_text(runner.hwnd)?==first.to_string_lossy(),"initial folder endpoint mismatch");
    go(&runner,&second)?;go(&runner,&third)?;
    let native_view=view(&runner)?;
    pointer(runner.hwnd,native_view,XBUTTON1);
    // Simulate a driver also emitting WM_APPCOMMAND for the same physical input.
    app(runner.hwnd,native_view,true);settled(&runner)?;
    ensure!(path(&runner)==ShellLocation::Path(second.clone()),"duplicate forms navigated twice");
    ensure!(folder_text(runner.hwnd)?==second.to_string_lossy(),"back navigation left a stale folder endpoint");
    pointer(runner.hwnd,view(&runner)?,XBUTTON2);settled(&runner)?;
    ensure!(path(&runner)==ShellLocation::Path(third.clone()),"forward side button failed");
    thread::sleep(Duration::from_millis(160));
    app(runner.hwnd,view(&runner)?,true);settled(&runner)?;
    ensure!(path(&runner)==ShellLocation::Path(second.clone()),"driver-only back command failed");
    thread::sleep(Duration::from_millis(160));
    app(runner.hwnd,view(&runner)?,false);settled(&runner)?;
    ensure!(path(&runner)==ShellLocation::Path(third.clone()),"driver-only forward command failed");

    let edit=runner.slot.borrow().as_ref().unwrap().address_edit;
    unsafe { runner.slot.borrow_mut().as_mut().unwrap().focus_address(); }
    pump(runner.hwnd,20);
    let before=navigation::window_text(edit);
    pointer(runner.hwnd,view(&runner)?,XBUTTON1);app(runner.hwnd,edit,true);pump(runner.hwnd,40);
    ensure!(path(&runner)==ShellLocation::Path(third.clone()) && navigation::window_text(edit)==before,"side button changed the folder or address text while editing");
    let rename=unsafe { child(runner.hwnd,"EDIT","unchanged filename",0x52fe,ES_AUTOHSCROLL as u32,true)? };
    unsafe { let _=SetFocus(Some(rename)); }
    pointer(runner.hwnd,view(&runner)?,XBUTTON1);app(runner.hwnd,rename,true);pump(runner.hwnd,25);
    ensure!(path(&runner)==ShellLocation::Path(third.clone()) && navigation::window_text(rename)=="unchanged filename","rename text input was navigated away");
    let _=unsafe { DestroyWindow(rename) };
    runner.slot.borrow().as_ref().unwrap().focus_view();pump(runner.hwnd,20);
    // Root-relative Chinese paths used to panic before Shell saw the address.
    for name in ["中文目录","施工记录😀","é中混合"]{
        let target=output.join(name);std::fs::create_dir_all(&target)?;
        unsafe{runner.slot.borrow_mut().as_mut().unwrap().focus_address();SetWindowTextW(edit,PCWSTR(wide(&target.to_string_lossy()).as_ptr()))?;}
        address_input::handle(edit,WM_KEYDOWN,WPARAM(VK_RETURN.0 as usize));
        address_input::handle(edit,WM_KEYUP,WPARAM(VK_RETURN.0 as usize));settled(&runner)?;
        ensure!(path(&runner)==ShellLocation::Path(target),"Unicode Return did not navigate");
        ensure!(unsafe{IsWindow(Some(runner.hwnd))}.as_bool(),"Unicode address destroyed the file window");
    }
    go(&runner,&third)?;

    let endpoint=unsafe { FindWindowExW(Some(runner.hwnd),None,listary::CLASS,None)? };
    let forged=wide(r"E:\not-the-current-folder");
    let changed=unsafe { SendMessageW(endpoint,WM_SETTEXT,None,Some(LPARAM(forged.as_ptr()as isize))) };
    ensure!(changed.0==0 && folder_text(runner.hwnd)?==third.to_string_lossy(),"read-only folder endpoint accepted external text");
    let mut probe_state=serde_json::Value::String("not supplied; native endpoint only".into());
    if let Some(executable)=std::env::var_os("ZSDESK_LISTARY_TEST_PROBE") {
        use std::os::windows::process::CommandExt;
        use windows::Win32::{Foundation::{CloseHandle,HANDLE,WAIT_OBJECT_0},System::Threading::{CreateEventW,SetEvent,WaitForSingleObject}};
        struct Event(HANDLE);impl Drop for Event{fn drop(&mut self){let _=unsafe{CloseHandle(self.0)};}}
        struct ProbeProcess(std::process::Child);
        impl std::ops::Deref for ProbeProcess{type Target=std::process::Child;fn deref(&self)->&Self::Target{&self.0}}
        impl std::ops::DerefMut for ProbeProcess{fn deref_mut(&mut self)->&mut Self::Target{&mut self.0}}
        impl Drop for ProbeProcess{fn drop(&mut self){if !matches!(self.0.try_wait(),Ok(Some(_))){let _=self.0.kill();let _=self.0.wait();}}}
        let ready_name=format!("Local\\ZSDesk.ListaryProbe.{}.{}.Ready",std::process::id(),runner.hwnd.0 as usize);
        let run_name=format!("Local\\ZSDesk.ListaryProbe.{}.{}.Run",std::process::id(),runner.hwnd.0 as usize);
        let ready=Event(unsafe{CreateEventW(None,true,false,PCWSTR(wide(&ready_name).as_ptr()))}?);
        let run=Event(unsafe{CreateEventW(None,true,false,PCWSTR(wide(&run_name).as_ptr()))}?);
        let executable=PathBuf::from(executable);ensure!(executable.is_absolute(),"plugin probe must be absolute");
        let mut child=ProbeProcess(std::process::Command::new(executable).arg((runner.hwnd.0 as usize).to_string()).arg(&third)
            .env("ZSDESK_LISTARY_TEST_DESKTOP",format!("ZSDesk.IntegrationNavigation.{}",std::process::id()))
            .env("ZSDESK_LISTARY_TEST_READY",&ready_name).env("ZSDESK_LISTARY_TEST_RUN",&run_name)
            .creation_flags(0x08000000).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?);
        let started=Instant::now();let pid=child.id();
        loop {
            if unsafe{WaitForSingleObject(ready.0,0)}==WAIT_OBJECT_0{break;}
            if let Some(status)=child.try_wait()?{anyhow::bail!("plugin probe exited before ready: {status}");}
            if started.elapsed()>Duration::from_secs(10){let _=child.kill();let _=child.wait();anyhow::bail!("plugin probe readiness timed out");}
            pump(runner.hwnd,20);
        }
        let paused=Instant::now();unsafe{SetEvent(run.0)}?;
        // Deliberately do not pump or dispatch sent messages on the target STA.
        // A synchronous WM_GETTEXT implementation cannot complete this check.
        let status=loop {
            if let Some(status)=child.try_wait()?{break status;}
            if paused.elapsed()>Duration::from_millis(1200){let _=child.kill();let _=child.wait();anyhow::bail!("folder read blocked on a paused target UI thread");}
            thread::sleep(Duration::from_millis(2));
        };
        ensure!(status.success(),"official API plugin probe returned {status}");
        probe_state=serde_json::json!({"passed":true,"pid":pid,"exit":status.code(),"method":"IFileAppPlugin/IFileWindow/IGetFolder with cross-process cached caption",
            "target_pump_paused":true,"paused_read_milliseconds":paused.elapsed().as_millis(),"deadline_milliseconds":1200});
    }
    {
        let mut state=runner.slot.borrow_mut();let state=state.as_mut().unwrap();
        let mut other=state.session.active_tab().clone();other.id=2;state.session.tabs.push(other);state.session.active_tab=1;
        state.publish_listary_folder();ensure!(folder_text(runner.hwnd)?.is_empty(),"newly selected tab exposed the old tab directory");
        state.session.active_tab=0;state.publish_listary_folder();
        state.session.active_tab_mut().replace_current(ShellLocation::ThisPc);state.publish_listary_folder();
        ensure!(folder_text(runner.hwnd)?.is_empty(),"virtual folder exposed an unrelated filesystem path");
        state.session.active_tab_mut().replace_current(ShellLocation::Search{query:"test".into(),scope:Some(third.clone())});state.publish_listary_folder();
        ensure!(folder_text(runner.hwnd)?.is_empty(),"search results were advertised as a single folder");
    }
    drop(runner);pump(HWND::default(),25);
    ensure!(!unsafe { IsWindow(Some(endpoint)) }.as_bool(),"folder endpoint survived its owner");
    Ok(serde_json::json!({"bookmark_folder_link":true,"new_tab_toggle":true,"address_drag":true,"native_shell_history":true,"child_side_back_forward":true,"driver_app_commands":true,"duplicate_driver_pair_once":true,
        "address_and_rename_protected":true,"pending_and_tab_paths_cleared":true,"virtual_and_search_paths_empty":true,"read_only_endpoint":true,"endpoint_destroyed":true,"listary_plugin_contract":probe_state,"actual_listary_application":"not exercised"}))
}

#[test]
#[ignore="Private-desktop side-button and Listary protocol test; requires ZSDESK_NATIVE_TEST_OUTPUT"]
fn native_side_buttons_and_listary_folder_contract()->Result<()> {
    isolated_navigation("integration-navigation", run)
}

#[test]
#[ignore = "Real Shell view on an unswitched private desktop"]
fn native_auto_name_width_and_tab_limit() -> Result<()> {
    isolated_navigation("auto-width", |root| {
        unsafe { OleInitialize(None)?; }
        let _apartment = Apartment;
        let short=root.join("short");
        let long=root.join("long");
        fs::create_dir_all(&short)?;
        fs::create_dir_all(&long)?;
        fs::write(short.join("a.txt"),b"sample")?;
        fs::write(long.join("测试名称列自动调整宽度的长文件名-很长的文件名-01234567890123456789.txt"),b"sample")?;
        let runner=create(root)?;
        let width=|dir:&Path|->Result<u32>{
            go(&runner,dir)?;
            {
                let state=runner.slot.borrow();
                let state=state.as_ref().unwrap();
                state.browser.as_ref().unwrap().set_view_mode(4,16)?;
                state.schedule_name_fit();
            }
            pump(runner.hwnd,550);
            let slot=runner.slot.borrow();
            let (columns,_)=slot.as_ref().unwrap().browser.as_ref().unwrap().current_columns().context("columns")?;
            Ok(columns.first().context("name")?.width)
        };
        let narrow=width(&short)?;
        let wide=width(&long)?;
        ensure!(wide>narrow+40,"Name column was not fitted: {narrow} -> {wide}");
        let measured=width(&short)?;
        let manual=measured+157;
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            let mut bounds=RECT::default();unsafe{GetWindowRect(state.view_hwnd,&mut bounds)?;}
            state.name_column_press(&MSG{hwnd:state.view_hwnd,message:WM_LBUTTONDOWN,pt:POINT{x:bounds.left+measured as i32,y:bounds.top+8},..Default::default()});
            ensure!(state.name_drag.is_some(),"missed header gesture");
            let browser=state.browser.as_ref().unwrap();let (_,dpi)=browser.name_width().context("visible name width")?;
            ensure!(browser.apply_name_width(manual,dpi),"could not widen name");
            state.finish_name_width();
            ensure!(storage::load(&state.config_path)?.ui.manual_name_widths.len()==1,"width not saved in shared profile");
        }
        ensure!(width(&long)?==wide,"manual width leaked into another folder");
        ensure!(width(&short)?.abs_diff(manual)<=2,"delayed auto fit shrank user width");
        runner.slot.borrow_mut().as_mut().unwrap().reset_name_width();
        pump(runner.hwnd,300);
        go(&runner,&long)?;
        ensure!(width(&short)?.abs_diff(measured)<=2,"reset did not restore fitting");
        println!("Name width persisted: {measured} -> {manual} -> {measured}");
        super::interaction_regression::side_tab_controls(&runner.slot,runner.hwnd)?;
        let mut slot=runner.slot.borrow_mut();
        let state=slot.as_mut().unwrap();
        state.session.ui.limit_folder_tabs=true;
        for _ in 0..10{
            let id=state.session.take_id();
            state.session.tabs.push(ExplorerTab::new(id,ShellLocation::Path(short.clone())));
        }
        state.session.tabs[1].locked=true;
        let current=state.session.active_tab().id;
        state.make_tab_room();
        ensure!(state.session.tabs.len()==10 && state.session.active_tab().id==current && state.session.tabs[1].locked
            && state.closed_tabs.len()==1,"automatic tab retirement lost a live or locked tab");
        Ok(serde_json::json!({"short_width":narrow,"long_width":wide,"restorable":true}))
    })
}

#[test]
#[ignore = "Real address edit pixels and per-source navigation on a private desktop"]
fn native_tab_sources_and_address_selection_contrast() -> Result<()> {
    isolated_navigation("sources", |root| {
        unsafe { OleInitialize(None)?; }
        let _apartment = Apartment;
        verify_source_modes_and_selection(root)?;
        Ok(serde_json::json!({"tab_sources":true, "address_contrast":true}))
    })
}

#[test]
#[ignore = "Empty filtered Recycle Bin in the inactive pane, no file operations"]
fn native_empty_bin_releases_only_the_inactive_view() -> Result<()> {
    isolated_navigation("bin", |root| {
        unsafe { OleInitialize(None)?; }
        let _apartment = Apartment;
        verify_bin_release(root)?;
        Ok(serde_json::json!({"retired_empty_view":true, "filtered_empty_bin":true}))
    })
}

fn isolated_navigation(name: &str, exercise: fn(&Path) -> Result<serde_json::Value>) -> Result<()> {
    let output=PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("output")?).join(name);
    ensure!(output.is_absolute(),"absolute output required");fs::create_dir_all(&output)?;
    let foreground=unsafe { GetForegroundWindow() };let name=wide(&format!("ZSDesk.IntegrationNavigation.{}",std::process::id()));
    let desktop=unsafe { CreateDesktopW(name.as_ptr(),ptr::null(),ptr::null(),0,0x000f00ff,ptr::null()) };
    ensure!(!desktop.is_null(),"private desktop creation failed");let raw=desktop as usize;let target=output.clone();
    let checks=thread::spawn(move||->Result<serde_json::Value>{ensure!(unsafe { SetThreadDesktop(raw as*mut c_void) }!=0,"SetThreadDesktop failed");exercise(&target)}).join().map_err(|_|anyhow::anyhow!("native integration test panicked")).and_then(|result|result);
    let closed=unsafe { CloseDesktop(desktop) }!=0;let current=unsafe { GetForegroundWindow() };let mut pid=0;unsafe { GetWindowThreadProcessId(current,Some(&mut pid)); }
    let isolated=pid!=std::process::id();let report=serde_json::json!({"state":if checks.is_ok()&&closed&&isolated{"passed"}else{"failed"},"checks":checks.as_ref().map_err(|error|format!("{error:#}")),"desktop_closed":closed,"test_did_not_activate":isolated,"foreground_unchanged":foreground==current,"desktop_switched":false});
    fs::write(output.join("verification.current.json"),serde_json::to_vec_pretty(&report)?)?;println!("{report}");checks?;ensure!(closed&&isolated,"desktop cleanup/isolation failed");Ok(())
}

#[test]
#[ignore="Private desktop with generated images and video, no user folders or input"]
fn native_organizer_pins_colors_and_mixed_resolution_sort()->Result<()>{
    isolated_navigation("organizer",|root|{
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        let media=root.join("media");ensure!(media.join("B.mp4").is_file(),"missing generated fixtures");
        // Exceed a single metadata timer batch, including when all handlers are cached.
        for i in 0..64 {fs::copy(media.join("C.png"),media.join(format!("extra-{i}.png")))?;}
        let isolated=root.join(format!("session-{}",std::process::id()));
        fs::create_dir_all(&isolated)?;
        let runner=create(&isolated)?;
        go(&runner,&media)?;
        let pin=media.join("项目");
        let profile=runner.slot.borrow().as_ref().unwrap().config_path.clone();
        let requested=media.join("C.png");
        ensure!(!crate::instance::forward_selection(&root.join("another-profile.json"),&requested)?,"wrong profile accepted Listary request");
        ensure!(crate::instance::forward_selection(&profile,&requested)?,"active window refused Listary request");
        let start=Instant::now();
        loop{
            pump(runner.hwnd,10);
            let slot=runner.slot.borrow();let state=slot.as_ref().unwrap();
            if state.browser.as_ref().unwrap().selection_paths_limit(2)==[requested.to_string_lossy().to_string()]{break;}
            ensure!(start.elapsed()<Duration::from_secs(5),"Listary selection missing");
        }
        println!("Direct file reveal completed after {:?}",start.elapsed());
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            for id in ["quick-sort-bar","media-resolution","folder-pin-bar","folder-color-marks"]{
                state.apply_interface_choice(id);
            }
            state.mark_folder(pin.clone(),true);
            let ui=storage::update_shared_ui(&state.config_path,|ui|{ui.file_colors.insert(pin.clone(),4);ui.clone()})?;
            state.sync_tree_input(&ui);
        }
        settled(&runner)?;
        unsafe{SetWindowPos(runner.hwnd,None,0,0,1780,820,SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOZORDER)}?;
        pump(runner.hwnd,300);
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            for index in 0..6{
                let (_,rect)=state.organizer.sort_hint(index);
                ensure!(!rect.is_empty() && state.chrome_hit(rect.x+rect.width/2,rect.y+rect.height/2)==Hit::QuickSort(index),
                    "missing button {index}, row={:?}",state.layout.command_row);
            }
            ensure!(!state.organizer.bar.is_empty() && state.layout.browser.y>=state.organizer.bar.bottom(),"pin shelf overlap");
            ensure!(state.session.ui.file_colors.get(&pin)==Some(&4),"color was lost");
            let saved=storage::load(&state.config_path)?;
            ensure!(saved.ui.pinned_folders.contains(&pin)&&saved.ui.folder_color_marks&&saved.ui.media_resolution,"settings not persisted");
            ensure!(size_units::find_list(state.view_hwnd).is_some(),"no renderer for label colors");
            state.sort_media(true);
        }
        let ordered=|expected:[&str;3]|->Result<()>{
            let end=Instant::now()+Duration::from_secs(12);
            loop{
                pump(runner.hwnd,60);
                let slot=runner.slot.borrow();let state=slot.as_ref().unwrap();
                let names=state.browser.as_ref().unwrap().item_paths_limit(110).into_iter().filter_map(|s|{
                    let leaf=Path::new(&s).file_name()?.to_str()?.to_string();
                    (["A.png","B.mp4","C.png"].contains(&leaf.as_str())).then_some(leaf)
                }).collect::<Vec<_>>();
                if names==expected{return Ok(());}
                ensure!(Instant::now()<end,"resolution mismatch, got {names:?} expected {expected:?}, status {}",state.status);
            }
        };
        ordered(["C.png","B.mp4","A.png"])?;
        {
            use windows::core::Interface;
            use windows::Win32::UI::Shell::{IFolderView2, IColumnManager, CM_ENUM_VISIBLE};
            let slot=runner.slot.borrow();let state=slot.as_ref().unwrap();
            let shell=unsafe{state.browser.as_ref().unwrap().current_view()}?;
            let view:IFolderView2=shell.cast()?;
            let cm:IColumnManager=shell.cast()?;
            let mut columns=vec![windows::Win32::Foundation::PROPERTYKEY::default();unsafe{cm.GetColumnCount(CM_ENUM_VISIBLE)}? as usize];
            unsafe{cm.GetColumns(CM_ENUM_VISIBLE,&mut columns)}?;
            ensure!(columns.contains(&media_sort::DIMENSIONS),"dimensions column missing");
            ensure!(unsafe{view.GetSortColumnCount()}? >= 2,"numeric width/height sort missing");
        }
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            state.quick_sort(5);
        }
        ordered(["A.png","B.mp4","C.png"])?;
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            state.mark_folder(pin,true);
            ensure!(state.organizer.bar.is_empty(),"unpin left an empty band");
            state.browser.as_ref().unwrap().set_sort(zsdesk_windows::shell::commands::Column::Name,true)?;
            state.refresh_sort_buttons();
            ensure!(!state.media.enabled(),"native header change left media sorting active");
            state.quick_sort(0);
            ensure!(state.browser.as_ref().unwrap().sort()==Some((zsdesk_windows::shell::commands::Column::Name,false)),"name shortcut did not reverse order");
        }
        Ok(serde_json::json!({"mixed_media":true,"ascending_and_descending":true,"pin_restore":true,"color_list":true}))
    })
}
#[test]
#[ignore="Original Shell renderer without size, color or font preferences, on an isolated desktop"]
fn native_ctrl_click_directui_folder()->Result<()>{
    isolated_navigation("ctrl-directui",|root|{
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        let runner=create(root)?;
        let dir=root.join("root");let target=dir.join("素材");
        fs::create_dir_all(&target)?;
        go(&runner,&dir)?;
        {
            let mut slot=runner.slot.borrow_mut();let s=slot.as_mut().unwrap();
            s.apply_interface_choice("ctrl-click-folder-tab");
            s.browser.as_ref().unwrap().set_view_mode(4,16)?;
        }
        settled(&runner)?;pump(runner.hwnd,360);
        let hwnd=view(&runner)?;
        let mut click=hover_preview::MiddleClick::new(runner.hwnd);
        let old=runner.slot.borrow().as_ref().unwrap().session.tabs.len();
        let mut matched=false;
        for y in [42,32,52,62,70,79,88,98,110,122]{
            let mut pt=POINT{x:46,y};
            let lp=LPARAM(((y<<16)|46)as isize);
            unsafe{ClientToScreen(hwnd,&mut pt)}.ok()?;
            let mut msg=MSG{hwnd,pt,lParam:lp,wParam:WPARAM(9),message:WM_LBUTTONDOWN,..Default::default()};
            if !click.process(&msg,&runner.slot){continue;}
            msg.wParam=WPARAM(8);msg.message=WM_LBUTTONUP;
            ensure!(click.process(&msg,&runner.slot),"release failed");
            matched=true;break;
        }
        ensure!(matched,"default Shell item not recognized");
        settled(&runner)?;pump(runner.hwnd,120);
        ensure!(path(&runner)==ShellLocation::Path(target) && runner.slot.borrow().as_ref().unwrap().session.tabs.len()==old+1,"default view did not open the exact folder");
        Ok(serde_json::json!({"default_renderer":true}))
    })
}
#[test]
#[ignore="Local Ctrl+click through the actual Shell list on an unswitched desktop"]
fn native_ctrl_click_folder_tab_and_multiselect()->Result<()>{
    isolated_navigation("ctrl-click",|root|{
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        let runner=create(root)?;
        let dir=root.join("测试");let target=dir.join("模型库");
        fs::create_dir_all(&target)?;fs::write(dir.join("project.txt"),b"demo")?;
        go(&runner,&dir)?;
        {
            let mut slot=runner.slot.borrow_mut();let s=slot.as_mut().unwrap();
            ensure!(!s.session.ui.ctrl_click_folder_tab && !s.session.ui.thumbnail_folder_sizes,"new settings are not opt-in");
            s.apply_interface_choice("thumbnail-folder-sizes");
        }
        settled(&runner)?;pump(runner.hwnd,160);
        let list={
            let slot=runner.slot.borrow();let s=slot.as_ref().unwrap();
            s.browser.as_ref().unwrap().set_view_mode(4,16)?;
            size_units::find_list(s.view_hwnd).context("native click target")?
        };
        pump(runner.hwnd,160);
        let event=|i:usize,down:bool|->Result<MSG>{
            let mut r=RECT{left:LVIR_LABEL as i32,..Default::default()};
            ensure!(unsafe{SendMessageW(list,LVM_GETITEMRECT,Some(WPARAM(i)),Some(LPARAM(&mut r as*mut _ as isize)))}.0!=0,"missing row");
            let mut pt=POINT{x:r.left+6,y:(r.top+r.bottom)/2};
            let lp=LPARAM(((pt.x as u16 as u32)|((pt.y as u16 as u32)<<16))as isize);
            unsafe{ClientToScreen(list,&mut pt)}.ok()?;
            Ok(MSG{hwnd:list,pt,lParam:lp,wParam:WPARAM(if down{9}else{8}),message:if down{WM_LBUTTONDOWN}else{WM_LBUTTONUP},..Default::default()})
        };
        let mut click=hover_preview::MiddleClick::new(runner.hwnd);
        let items=runner.slot.borrow().as_ref().unwrap().browser.as_ref().unwrap().item_paths_limit(3);
        let index=items.iter().position(|x|Path::new(x)==target).context("folder row")?;
        ensure!(!click.process(&event(index,true)?,&runner.slot),"disabled Ctrl+click intercepted");
        runner.slot.borrow_mut().as_mut().unwrap().apply_interface_choice("ctrl-click-folder-tab");
        ensure!(!click.process(&event(1-index,true)?,&runner.slot),"file Ctrl selection intercepted");
        let mut shifted=event(index,true)?;shifted.wParam.0|=4;
        ensure!(!click.process(&shifted,&runner.slot),"Ctrl+Shift selection intercepted");
        let count=runner.slot.borrow().as_ref().unwrap().session.tabs.len();
        ensure!(click.process(&event(index,true)?,&runner.slot),"Ctrl+click folder not intercepted");
        ensure!(click.process(&event(index,false)?,&runner.slot),"folder release not consumed");
        settled(&runner)?;pump(runner.hwnd,160);
        ensure!(path(&runner)==ShellLocation::Path(target),"wrong Ctrl+click destination");
        let slot=runner.slot.borrow();let state=slot.as_ref().unwrap();
        ensure!(state.session.tabs.len()==count+1,"not exactly one new tab");
        let ui=storage::load(&state.config_path)?.ui;ensure!(ui.ctrl_click_folder_tab && ui.thumbnail_folder_sizes && !ui.everything_folder_sizes,"independent settings lost");
        Ok(serde_json::json!({"folder_tab":true,"files_native":true,"disabled_native":true}))
    })
}

#[test]
#[ignore="Private desktop, excludes all user Recycle Bin items"]
fn native_dark_recycle_tab_exit_keeps_themed_browser()->Result<()>{
    isolated_navigation("dark-recycle-exit",|root|{
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        let runner=create(root)?;
        let target=path(&runner);
        {
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            state.session.ui.appearance.color_scheme=zsdesk_core::model::explorer::ColorScheme::Dark;
            state.apply_theme();
            state.session.tabs.push(ExplorerTab::new(2,ShellLocation::Shell{parsing_name:"shell:RecycleBinFolder".into(),title:"回收站".into(),pidl:None}));
            state.session.active_tab=1;state.session.next_id=3;
            state.reset_browser_host()?;unsafe{state.navigate_current();}
        }
        settled(&runner)?;
        let source={
            let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            ensure!(state.dark && state.browser_role==BrowserRole::RecycleBin,"fixture did not enter dark bin");
            let source=state.browser_source;unsafe{state.select_tab(0);}
            ensure!(state.browser_source==source,"created a fresh unthemed container");source
        };
        settled(&runner)?;
        ensure!(path(&runner)==target && runner.slot.borrow().as_ref().unwrap().browser_source==source,"lost themed browser");
        Ok(serde_json::json!({"dark_container_preserved":true}))
    })
}

#[test]
#[ignore="Hidden Shell view on a private desktop. Operates only on generated test data."]
fn native_file_edit_does_not_accept_a_stale_parent_completion()->Result<()>{
    isolated_navigation("edit-stability",|root|{
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        let runner=create(root)?;
        let original=path(&runner);
        let folder=original.as_path().context("ordinary fixture")?.to_path_buf();
        let child=folder.join("temporary-child");fs::create_dir_all(&child)?;
        let sample=child.join("only-a-fixture.txt");fs::write(&sample,b"temporary")?;
        let leaf=ShellLocation::Path(child.clone());
        go(&runner,&child)?;
        let before=path(&runner);ensure!(before==leaf,"child navigation did not settle");
        let view=view(&runner)?;
        zsdesk_windows::shell::file_transfer::note_edit(view);
        ensure!(zsdesk_windows::shell::file_transfer::recent_edit(view),"missing view edit tag");
        fs::remove_file(&sample)?;
        unsafe{runner.slot.borrow_mut().as_mut().unwrap().navigation_completed(original.clone());}
        pump(runner.hwnd,160);
        ensure!(path(&runner)==before,"stale parent completion displaced the edited directory");
        let created=child.join("新建文件夹");fs::create_dir_all(&created)?;
        unsafe{runner.slot.borrow_mut().as_mut().unwrap().navigation_completed(original.clone());}
        pump(runner.hwnd,160);
        ensure!(path(&runner)==before,"creation displaced the edited directory");
        let started=Instant::now();
        unsafe{runner.slot.borrow_mut().as_mut().unwrap().travel(true);}
        settled(&runner)?;ensure!(path(&runner)==original,"explicit Back was blocked");
        let back_ms=started.elapsed().as_millis();
        let start=Instant::now();go(&runner,&child)?;let enter_ms=start.elapsed().as_millis();
        let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
        let ticket=state.identity_for_source(state.browser_source).context("pane")?;
        let old=state.session.tabs.len();drop(slot);
        ensure!(pane_input::post(runner.hwnd,ticket,pane_input::Intent::OpenExplicit{path:created.clone(),new_window:false}),"new tab dispatch failed");
        settled(&runner)?;ensure!(path(&runner).as_path()==Some(created.as_path()),"new tab location");
        ensure!(runner.slot.borrow().as_ref().unwrap().session.tabs.len()==old+1,"new tab lost");
        Ok(serde_json::json!({"stale_parent_ignored":true,"explicit_navigation":true,"new_tab":true,
          "back_ms_including_pump":back_ms,"enter_ms_including_pump":enter_ms}))
    })
}

#[test]
#[ignore="Read-only Quick access hit testing on an unswitched private desktop. No pin changes."]
fn native_quick_access_targets_and_pin_provider()->Result<()>{
    isolated_navigation("quick-access",|root|{
        use windows::Win32::UI::Controls::{TVM_GETNEXTITEM,TVM_GETITEMRECT,TVGN_ROOT,TVGN_CHILD,TVGN_NEXT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        unsafe{OleInitialize(None)?;}let _apt=Apartment;
        use crate::context_menu_process::{self as worker,isolation_tests::Environment};
        let _desktop=Environment::set("ZSDESK_MENU_TEST_DESKTOP",format!("ZSDesk.IntegrationNavigation.{}",std::process::id()));
        let _workspace=Environment::set("ZSDESK_MENU_ROOT",root.join("workers"));
        let _probe=Environment::set("ZSDESK_MENU_TEST_PROBE","menu-dismiss");
        let runner=create(root)?;
        {let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
            state.session.ui.context_menu.mode=zsdesk_core::model::explorer::ContextMenuMode::Windows11;
            state.session.ui.context_menu.quick_first=false;
            crate::context_preferences::publish(&state.config_path,&state.session.ui.context_menu);
        }
        let before=path(&runner);
        let (hwnd,tree)=runner.slot.borrow().as_ref().unwrap().tree.as_ref().context("missing navigation tree")?.menu_control().context("tree view")?;
        let next=|how:u32,id:isize|unsafe{SendMessageW(hwnd,TVM_GETNEXTITEM,Some(WPARAM(how as usize)),Some(LPARAM(id)))}.0;
        let end=Instant::now()+Duration::from_secs(5);
        while next(TVGN_CHILD,next(TVGN_ROOT,0))==0&&Instant::now()<end{pump(runner.hwnd,50);}
        let mut node=next(TVGN_CHILD,next(TVGN_ROOT,0));
        let mut client=RECT::default();unsafe{GetClientRect(hwnd,&mut client)?;}
        let mut count=0;let mut resolved=0;let mut fullrow=0;let mut shell=0;let mut direct=0;
        let mut targets=std::collections::HashSet::new();
        let mut clicked=None;
        while node!=0&&count<24{
            let mut r=RECT::default();unsafe{std::ptr::write_unaligned((&mut r as *mut RECT).cast::<isize>(),node);}
            let ok=unsafe{SendMessageW(hwnd,TVM_GETITEMRECT,Some(WPARAM(1)),Some(LPARAM((&mut r as *mut RECT)as isize)))}.0;
            if ok==0||r.bottom>client.bottom{break;}
            if r.top>=0{
                count+=1;
                let mut label=POINT{x:r.left+2,y:(r.top+r.bottom)/2};
                unsafe{ClientToScreen(hwnd,&mut label)}.ok()?;
                let mut edge=POINT{x:client.right-12,y:(r.top+r.bottom)/2};unsafe{ClientToScreen(hwnd,&mut edge)}.ok()?;
                if let Some(id)=navigation_menu::probe_item(hwnd,&tree,label){
                    resolved+=1;
                    if navigation_menu::probe_item(hwnd,&tree,edge).as_ref()==Some(&id){fullrow+=1;}
                    if let Ok(item)=zsdesk_windows::shell::pidl::item_from_pidl(&id){
                        if unsafe{item.BindToHandler::<_,windows::Win32::UI::Shell::IContextMenu>(None,&windows::Win32::UI::Shell::BHID_SFUIObject)}.is_ok(){direct+=1;}
                    }
                    if zsdesk_windows::shell::menu::ShellMenu::for_items(runner.hwnd,std::slice::from_ref(&id)).is_ok(){shell+=1;}
                    if count>=5 || clicked.is_none(){clicked=Some((r.left+2,(r.top+r.bottom)/2,id.clone()));}
                    targets.insert(id);
                }
            }
            node=next(TVGN_NEXT,node);
        }
        println!("Quick access: rows={count}, label={resolved}, row={fullrow}, unique={}, parent_bind={shell}, item_bind={direct}",targets.len());
        ensure!(resolved==count && fullrow==count && targets.len()==count,"unresolved or ambiguous Quick access target");
        if let Some((x,y,id))=clicked {
            let lp=LPARAM(((x as u16 as u32)|((y as u16 as u32)<<16))as isize);
            unsafe{SendMessageW(hwnd,WM_RBUTTONDOWN,Some(WPARAM(2)),Some(lp));SendMessageW(hwnd,WM_RBUTTONUP,Some(WPARAM(0)),Some(lp));}
            ensure!(navigation_menu::test_active(runner.hwnd),"no tree menu created for actual click");
            let until=Instant::now()+Duration::from_secs(12);
            while navigation_menu::test_active(runner.hwnd){pump(runner.hwnd,12);ensure!(Instant::now()<until,"tree menu timeout");}
            let diag=worker::read_recent_diagnostics()["current"].clone();
            println!("Provider result: error={} observed={} phase={}",diag["error"],diag["timing"]["menu_open_observation"],diag["phase"]);
            worker::shutdown_idle_worker();
            let menu=zsdesk_windows::shell::menu::ShellMenu::for_items(runner.hwnd,&[id])?;
            menu.populate(false,false)?;
            let verbs=(0..unsafe{GetMenuItemCount(Some(menu.hmenu()))}).filter_map(|i|menu.verb(unsafe{GetMenuItemID(menu.hmenu(),i)})).filter(|v|v.contains("home")||v.contains("frequent")).collect::<Vec<_>>();
            println!("Tree collection verbs: {verbs:?}");
            ensure!(diag["error"].is_null()&&diag["timing"]["menu_open_observation"].is_string(),"no tree menu presented");
        }
        // Ignore bursts caused by icons or duplicate provider updates. Keeping
        // the native node stable also preserves hover and expansion state.
        for i in 0..4{
            for _ in 0..16{post(runner.hwnd,zsdesk_windows::shell::WM_QUICK_ACCESS_CHANGED,0,0);}
            let until=Instant::now()+Duration::from_secs(5);
            loop{
                pump(runner.hwnd,80);
                if runner.slot.borrow().as_ref().unwrap().quick_refresh.completed()>i{break;}
                ensure!(Instant::now()<until,"Quick access refresh worker did not complete");
            }
        }
        let rebuilds=runner.slot.borrow().as_ref().unwrap().quick_refresh.rebuilds;
        ensure!(rebuilds<=1,"unchanged Quick access rebuilt {rebuilds} times");
        println!("64 repeated notifications: {rebuilds} Quick access rebuilds");
        ensure!(before==path(&runner),"right-click probe navigated");
        Ok(serde_json::json!({"rows":count,"full_row":fullrow,"no_navigation":true,"pins_modified":false}))
    })
}
