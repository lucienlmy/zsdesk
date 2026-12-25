//! Real Shell reveal API through the application registry into native views.
use super::*;
use anyhow::{Context,ensure};
use std::{ffi::c_void,fs,path::{Path,PathBuf},thread,time::{Duration,Instant}};
use crate::shell_window_registry::{Registry,RevealFixtureScope,fixture_window_snapshot};
use windows::{core::Interface,Win32::{System::{Com::{CoCreateInstance,CLSCTX_LOCAL_SERVER},Variant::InitVariantFromBuffer},
    UI::Shell::{IShellWindows,IWebBrowserApp,ShellWindows,SHOpenFolderAndSelectItems,SWC_BROWSER,SWFO_NEEDDISPATCH,Common::ITEMIDLIST}}};

#[link(name="user32")]unsafe extern "system"{
    fn CreateDesktopW(name:*const u16,device:*const u16,mode:*const c_void,flags:u32,access:u32,attributes:*const c_void)->*mut c_void;
    fn GetThreadDesktop(thread:u32)->*mut c_void;
    fn SetThreadDesktop(desktop:*mut c_void)->i32;
    fn CloseDesktop(desktop:*mut c_void)->i32;
}
struct Apartment;
impl Drop for Apartment{fn drop(&mut self){unsafe{OleUninitialize();}}}
struct Runner{hwnd:HWND,slot:Box<Slot>}
impl Drop for Runner{fn drop(&mut self){if self.slot.borrow().is_some(){let _=unsafe{DestroyWindow(self.hwnd)};}}}

fn pump(){
    for _ in 0..512{
        let mut message=MSG::default();if !unsafe{PeekMessageW(&mut message,None,0,0,PM_REMOVE)}.as_bool(){break;}
        if message.message!=WM_QUIT{unsafe{let _=TranslateMessage(&message);DispatchMessageW(&message);}}
    }
}
fn wait_for(label:&str,mut predicate:impl FnMut()->bool)->Result<()>{
    let deadline=Instant::now()+Duration::from_secs(12);
    loop{pump();if predicate(){return Ok(());}
        ensure!(Instant::now()<deadline,"{label}");thread::sleep(Duration::from_millis(15));}
}
fn folder_pidl(path:&Path)->Result<Vec<u8>>{
    zsdesk_windows::shell::pidl::location_pidl(&ShellLocation::Path(path.into())).context("resolve reveal fixture PIDL")
}
fn child_pidl(absolute:&[u8])->Result<Vec<u8>>{
    ensure!(zsdesk_windows::shell::pidl::valid(absolute),"absolute fixture PIDL invalid");
    let mut at=0;let mut last=0;
    while at+2<=absolute.len(){let count=u16::from_le_bytes([absolute[at],absolute[at+1]])as usize;if count==0{break;}last=at;at+=count;}
    Ok(absolute[last..].to_vec())
}
fn selected(slot:&Slot,right:bool,expected:&[PathBuf])->bool{
    let Ok(slot)=slot.try_borrow()else{return false;};let Some(state)=slot.as_ref()else{return false;};
    let actual=state.pane_selection_paths(right);
    actual.len()==expected.len()&&expected.iter().all(|path|actual.iter().any(|value|crate::explorer_forwarder::same_path(Path::new(value),path)))
}

fn run(default_shell:(isize,u32),mut protected:Vec<(isize,u32)>,output:&Path)->Result<serde_json::Value>{
    use std::os::windows::fs::MetadataExt;
    unsafe{OleInitialize(None)}.context("initialize full-window reveal STA")?;let _apartment=Apartment;
    protected.extend(fixture_window_snapshot()?);protected.sort_unstable();protected.dedup();
    let root=output.join(format!("full-view-reveal-{}",std::process::id()));
    let left=root.join("left");let right=root.join("right 中文");
    for path in [&root,&left,&right]{fs::create_dir_all(path)?;ensure!(fs::symlink_metadata(path)?.file_attributes()&0x400==0,"fixture must use real directories");}
    let left_keep=left.join("keep-left.txt");let left_target=left.join("left-target.txt");
    let targets=[right.join("2.exe"),right.join("下载 中文.txt")];
    for path in [&left_keep,&left_target,&targets[0],&targets[1]]{fs::write(path,b"owned Shell reveal fixture; not an executable")?;}
    for index in 0..80{fs::write(right.join(format!("other-{index:03}.txt")),b"fixture")?;}
    let _fallbacks=RevealFixtureScope::new(protected,vec![left.clone(),right.clone()]);
    unsafe{InitCommonControlsEx(&INITCOMMONCONTROLSEX{dwSize:size_of::<INITCOMMONCONTROLSEX>()as u32,dwICC:ICC_STANDARD_CLASSES|ICC_BAR_CLASSES})}.ok()?;
    let instance=HINSTANCE(unsafe{GetModuleHandleW(None)}?.0);let class=wide("ZSDesk.Native.FullRevealRegression");
    unsafe{RegisterClassW(&WNDCLASSW{hInstance:instance,lpfnWndProc:Some(window_proc),lpszClassName:PCWSTR(class.as_ptr()),..Default::default()});}
    let mut session=ExplorerSession::default();session.tabs=vec![ExplorerTab::new(1,ShellLocation::Path(left.clone()))];session.active_tab=0;session.next_id=2;
    let slot=Box::new(RefCell::new(Some(WindowState::new(session,root.join("profile/explorer-session.json"),None,false))));
    let hwnd=unsafe{CreateWindowExW(WS_EX_NOACTIVATE,PCWSTR(class.as_ptr()),windows::core::w!("ZSDesk real reveal fixture"),
        WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,-30000,-30000,1040,700,None,None,Some(instance),Some((&*slot as*const Slot).cast()))}?;
    let runner=Runner{hwnd,slot};
    unsafe{runner.slot.borrow_mut().as_mut().unwrap().create(hwnd)?;let _=ShowWindow(hwnd,SW_SHOWNOACTIVATE);}
    wait_for("left fixture navigation did not complete",||runner.slot.borrow().as_ref().unwrap().shell_entries().len()==1)?;
    {
        let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
        state.toggle_dual_pane();
    }
    wait_for("second fixture pane did not initialize",||runner.slot.borrow().as_ref().unwrap().shell_entries().len()==2)?;
    {
        let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
        state.activate_pane(true);unsafe{state.navigate_to(ShellLocation::Path(right.clone()));}state.activate_pane(false);
    }
    wait_for("right fixture navigation did not complete",||{
        let slot=runner.slot.borrow();let state=slot.as_ref().unwrap();
        state.shell_entries().len()==2&&state.pane_title(true)==right.to_string_lossy()
    })?;
    {
        let mut slot=runner.slot.borrow_mut();let state=slot.as_mut().unwrap();
        state.browser.as_ref().unwrap().select_child(left_keep.file_name().unwrap())?;
        state.shell_registry=Some(Registry::new_for_fixture(hwnd,default_shell)?);state.publish_shell_windows();
    }
    wait_for("left sentinel was not selected",||selected(&runner.slot,false,std::slice::from_ref(&left_keep)))?;
    let shell:IShellWindows=unsafe{CoCreateInstance(&ShellWindows,None,CLSCTX_LOCAL_SERVER)}.context("connect real ShellWindows server")?;
    let left_pidl=folder_pidl(&left)?;let right_pidl=folder_pidl(&right)?;
    let registered=|bytes:&[u8]|->bool{
        let Ok(location)=(unsafe{InitVariantFromBuffer(bytes.as_ptr().cast(),bytes.len()as u32)})else{return false;};
        let mut found=0;
        let Ok(dispatch)=(unsafe{shell.FindWindowSW(&location,&windows::Win32::System::Variant::VARIANT::default(),SWC_BROWSER,&mut found,SWFO_NEEDDISPATCH)})else{return false;};
        let Ok(app)=dispatch.cast::<IWebBrowserApp>()else{return false;};
        unsafe{app.HWND()}.is_ok_and(|value|value.0==hwnd.0 as isize)
    };
    wait_for("real views were not registered",||registered(&left_pidl)&&registered(&right_pidl))?;
    let absolute=targets.iter().map(|path|folder_pidl(path)).collect::<Result<Vec<_>>>()?;
    let children=absolute.iter().map(|pidl|child_pidl(pidl)).collect::<Result<Vec<_>>>()?;
    let relative=children.iter().map(|pidl|pidl.as_ptr().cast::<ITEMIDLIST>()).collect::<Vec<_>>();
    // No Slot borrow is held across Shell COM: normal WM_SELECT dispatch must
    // run WindowState::apply_shell_selections and mutate the real native view.
    unsafe{SHOpenFolderAndSelectItems(right_pidl.as_ptr().cast(),Some(&relative),0)}.context("real reveal into inactive pane, relative children")?;
    wait_for("real right view did not select both relative children",||selected(&runner.slot,true,&targets))?;
    ensure!(runner.slot.borrow().as_ref().unwrap().active_pane_right,"revealed inactive pane did not become active");
    ensure!(selected(&runner.slot,false,std::slice::from_ref(&left_keep)),"revealing the right folder changed left selection");
    let absolute_child=[absolute[1].as_ptr().cast::<ITEMIDLIST>()];
    unsafe{SHOpenFolderAndSelectItems(right_pidl.as_ptr().cast(),Some(&absolute_child),0)}.context("real view Chromium absolute child")?;
    wait_for("real view did not select Chromium absolute child",||selected(&runner.slot,true,&targets[1..]))?;
    unsafe{SHOpenFolderAndSelectItems(absolute[0].as_ptr().cast(),None,0)}.context("real view absolute item without child array")?;
    wait_for("real view did not select absolute 2.exe",||selected(&runner.slot,true,&targets[..1]))?;
    let left_absolute=folder_pidl(&left_target)?;let left_child=child_pidl(&left_absolute)?;let left_children=[left_child.as_ptr().cast::<ITEMIDLIST>()];
    unsafe{SHOpenFolderAndSelectItems(left_pidl.as_ptr().cast(),Some(&left_children),0)}.context("real reveal back into inactive left pane")?;
    wait_for("real left view did not select requested file",||selected(&runner.slot,false,std::slice::from_ref(&left_target)))?;
    ensure!(!runner.slot.borrow().as_ref().unwrap().active_pane_right,"left reveal did not activate the left pane");
    ensure!(selected(&runner.slot,true,&targets[..1]),"left reveal changed right file selection");
    let mut registry=runner.slot.borrow_mut().as_mut().unwrap().shell_registry.take().context("fixture registry missing")?;
    registry.publish(Vec::new());
    wait_for("real view registrations were not revoked",||!registered(&left_pidl)&&!registered(&right_pidl))?;
    registry.stop();wait_for("real view registry worker did not stop",||registry.fixture_worker_finished())?;registry.stop();
    drop(registry);
    Ok(serde_json::json!({"state":"passed","fixture_root":root,"real_window_state":true,"real_shell_views":2,
        "actual_shell_api":true,"relative_children_selected":2,"chromium_absolute_child_selected":true,
        "absolute_item_selected":true,"inactive_pane_activated":true,"other_pane_selection_preserved":true,
        "registry_revoked":true,"registry_worker_stopped":true,"global_takeover_changed":false}))
}

#[test]
#[ignore="Requires ZSDESK_SHELL_API_FIXTURE_PROBE=1; real Shell API to real application views on an unswitched private desktop"]
fn native_full_window_shell_reveal_selects_real_items()->Result<()>{
    ensure!(std::env::var("ZSDESK_SHELL_API_FIXTURE_PROBE").as_deref()==Ok("1"),"explicit Shell API fixture opt-in required");
    let output=PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("isolated output required")?);
    ensure!(output.is_absolute(),"output must be absolute");fs::create_dir_all(&output)?;
    let shell=unsafe{GetShellWindow()};let mut pid=0;unsafe{GetWindowThreadProcessId(shell,Some(&mut pid));}
    ensure!(!shell.0.is_null()&&pid!=0,"default desktop Shell is not available");
    let default_shell=(shell.0 as isize,pid);let protected=fixture_window_snapshot()?;
    let foreground=unsafe{GetForegroundWindow()};
    let name=wide(&format!("ZSDesk.FullRevealProbe.{}",std::process::id()));
    let desktop=unsafe{CreateDesktopW(name.as_ptr(),std::ptr::null(),std::ptr::null(),0,0x000f00ff,std::ptr::null())};
    ensure!(!desktop.is_null(),"private full-reveal desktop creation failed");let handle=desktop as usize;let destination=output.clone();
    let result=thread::spawn(move||->Result<serde_json::Value>{
        let original=unsafe{GetThreadDesktop(windows::Win32::System::Threading::GetCurrentThreadId())};
        ensure!(unsafe{SetThreadDesktop(handle as*mut c_void)}!=0,"attach full-reveal desktop failed");
        let result=run(default_shell,protected,&destination);
        let restored=unsafe{SetThreadDesktop(original)}!=0;
        let result=result?;ensure!(restored,"release full-reveal thread desktop failed");Ok(result)
    }).join().map_err(|_|anyhow::anyhow!("full-reveal thread panicked")).and_then(|result|result);
    let closed=unsafe{CloseDesktop(desktop)}!=0;let mut foreground_pid=0;
    let after=unsafe{GetForegroundWindow()};unsafe{GetWindowThreadProcessId(after,Some(&mut foreground_pid));}
    let isolated=foreground_pid!=std::process::id();
    let report=serde_json::json!({"state":if result.is_ok()&&closed&&isolated{"passed"}else{"failed"},
        "checks":result.as_ref().map_err(|error|format!("{error:#}")),"private_desktop_closed":closed,
        "foreground_unchanged":foreground==after,"test_did_not_activate":isolated});
    fs::write(output.join("full-view-shell-reveal.current.json"),serde_json::to_vec_pretty(&report)?)?;
    println!("{report}");result?;ensure!(closed&&isolated,"full-reveal desktop cleanup/isolation failed");Ok(())
}


#[test]
#[ignore = "Private desktop, real Shell view, fixture-only WM_COPYDATA requests"]
fn native_forwarded_burst_opens_one_tab_and_confirms_late_selection() -> Result<()> {
    use crate::reveal::{encode, COPYDATA_TAG, VERIFY_TAG};
    let output = PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("isolated output")?);
    ensure!(output.is_absolute(), "absolute output required");
    let name = wide(&format!("ZSDesk.RevealBurst.{}", std::process::id()));
    let desktop = unsafe { CreateDesktopW(name.as_ptr(), std::ptr::null(), std::ptr::null(), 0, 0x000f00ff, std::ptr::null()) };
    ensure!(!desktop.is_null(), "create private desktop");
    let raw = desktop as usize;
    let result = thread::spawn(move || -> Result<()> {
        ensure!(unsafe { SetThreadDesktop(raw as *mut _) } != 0, "attach private desktop");
        unsafe { OleInitialize(None) }?;
        let _apartment = Apartment;
        let root = output.join(format!("burst-{}", std::process::id()));
        let initial = root.join("initial");
        let folder = root.join(r"中文 fixture\xwechat_files\wxid_test\msg\file\2026-12");
        fs::create_dir_all(&initial)?;
        for i in 0..180 {fs::write(initial.join(format!("cold-{i:03}.txt")),b"first open")?;}
        let launch_file=initial.join("cold-156.txt");
        fs::create_dir_all(&folder)?;
        let file = folder.join("定位, 1.txt");
        let other = folder.join("定位, 2.txt");
        for path in [&file, &other] { fs::write(path, b"owned reveal fixture")?; }
        for i in 0..180 { fs::write(folder.join(format!("list-{i:03}.txt")),b"row")?; }
        let mut session = ExplorerSession::default();
        session.tabs = vec![ExplorerTab::new(1, ShellLocation::Path(initial.clone()))];
        session.active_tab = 0;
        session.next_id = 2;
        session.ui.show_tree = false;
        session.ui.confirm_close_window = false;
        unsafe { InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        }) }.ok()?;
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }?.0);
        let class = windows::core::w!("ZSDesk.Native.RevealBurstFixture");
        unsafe { RegisterClassW(&WNDCLASSW { hInstance: instance, lpfnWndProc: Some(window_proc),
            lpszClassName: class, ..Default::default() }); }
        let slot = Box::new(RefCell::new(Some(WindowState::new(session, root.join("profile/explorer-session.json"),
            Some(launch_file.file_name().unwrap().to_owned()), false))));
        let hwnd = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, class, None, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            80, 80, 1040, 700, None, None, Some(instance), Some((&*slot as *const Slot).cast())) }?;
        let runner = Runner { hwnd, slot };
        unsafe {
            runner.slot.borrow_mut().as_mut().unwrap().create(hwnd)?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let send = |tag: usize, data: &[u8]| {
            let packet = COPYDATASTRUCT { dwData: tag, cbData: data.len() as u32, lpData: data.as_ptr().cast_mut().cast() };
            unsafe { SendMessageW(hwnd, WM_COPYDATA, None, Some(LPARAM(&packet as *const _ as isize))) }.0 == 1
        };
        let start = encode(&initial, &[]).unwrap();
        let cold = encode(&initial,std::slice::from_ref(&launch_file)).unwrap();
        let open = encode(&folder, &[]).unwrap();
        let select = encode(&folder, std::slice::from_ref(&file)).unwrap();
        let different = encode(&folder, std::slice::from_ref(&other)).unwrap();
        wait_for("initial folder", || send(VERIFY_TAG, &start))?;
        wait_for("first launch did not reveal the requested file", || send(VERIFY_TAG,&cold))?;
        ensure!(runner.slot.borrow().as_ref().unwrap().browser.as_ref().unwrap().focused_selection_visible()==Some(true),
            "first launch selection stayed off screen");
        println!("Cold launch located target without a second request");
        {
            let held = runner.slot.borrow_mut();
            let packet = COPYDATASTRUCT { dwData: COPYDATA_TAG, cbData: open.len() as u32, lpData: open.as_ptr().cast_mut().cast() };
            let busy = unsafe { SendMessageW(hwnd, WM_COPYDATA, None, Some(LPARAM(&packet as *const _ as isize))) };
            ensure!(busy.0 == crate::instance::OPEN_BUSY as isize && held.as_ref().unwrap().open_inbox.is_empty(),
                "reentrant request must report busy without queueing");
        }
        let began = Instant::now();
        for _ in 0..48 { ensure!(send(COPYDATA_TAG, &open), "burst refused"); }
        ensure!(runner.slot.borrow().as_ref().unwrap().open_inbox.len()==1, "duplicate queued opens");
        ensure!(!send(VERIFY_TAG, &open), "confirmed before navigation");
        wait_for("destination folder", || send(VERIFY_TAG, &open))?;
        let folder_ms = began.elapsed().as_millis();
        ensure!(!send(VERIFY_TAG, &select), "folder alone verified an absent selection");
        let cmd = serde_json::to_vec(&(Some(ShellLocation::Path(folder.clone())), Some("定位, 1.txt")))?;
        let began = Instant::now();
        for _ in 0..24 {
            ensure!(send(COPYDATA_TAG, &select), "selection refused");
            ensure!(send(crate::instance::OPEN_MAGIC, &cmd), "command line reveal refused");
        }
        ensure!(runner.slot.borrow().as_ref().unwrap().open_inbox.len()==1, "duplicate selection requests");
        wait_for("selection did not arrive", || send(VERIFY_TAG, &select))?;
        let select_ms = began.elapsed().as_millis();
        ensure!(!send(VERIFY_TAG, &different), "confirmed the wrong item");
        ensure!(send(COPYDATA_TAG, &different), "different selection refused");
        wait_for("second selection", || send(VERIFY_TAG, &different))?;
        ensure!(!send(VERIFY_TAG, &select), "stale selection confirmed");
        ensure!(send(COPYDATA_TAG, &start), "switching back refused");
        wait_for("initial folder again", || send(VERIFY_TAG, &start))?;
        {
            let slot = runner.slot.borrow();
            let state = slot.as_ref().unwrap();
            ensure!(state.session.tabs.len()==2 && state.open_requests.is_empty() && state.open_inbox.is_empty(),
                "extra tabs or work remained");
        }
        println!("96 repeated opens, one new tab, folder={folder_ms}ms, exact selection={select_ms}ms");
        // The receiver is already open. Explorer reported a selected item
        // before the guard acknowledged the mask but nothing on the next read.
        let recovered=crate::explorer_forwarder::first_wechat_packet(&folder,&file)?;
        ensure!(send(COPYDATA_TAG,&recovered),"warm reveal refused");
        wait_for("first pre-mask selection lost by warm receiver",||send(VERIFY_TAG,&select))?;
        ensure!(!send(VERIFY_TAG,&different),"warm reveal selected an unrelated item");
        println!("Warm receiver located the exact file from the pre-mask selection in one request");
        ensure!(send(COPYDATA_TAG,&start),"switch after warm reveal refused");
        wait_for("initial folder after warm reveal",||send(VERIFY_TAG,&start))?;
        // Reopen a saved tab with a different explicit selection. Check the
        // native view after layout and simulate a late scroll without input.
        let far = folder.join("list-165.txt");
        let far_request=encode(&folder,std::slice::from_ref(&far)).unwrap();
        ensure!(send(COPYDATA_TAG,&far_request),"long-list reveal refused");
        wait_for("long-list selection not visible",||send(VERIFY_TAG,&far_request))?;
        // Exercise a late sort AFTER the old 350 ms + 700 ms confirmation pair.
        let settled=Instant::now()+Duration::from_millis(1500);
        while Instant::now()<settled {pump();thread::sleep(Duration::from_millis(6));}
        {
            use windows::Win32::UI::Shell::{IFolderView2, SVSI_ENSUREVISIBLE};
            let slot=runner.slot.borrow();
            let browser=slot.as_ref().unwrap().browser.as_ref().unwrap();
            let shell=unsafe{browser.current_view()}?;
            let view:IFolderView2=shell.cast()?;
            let focus=unsafe{view.GetFocusedItem()}?;
            ensure!(browser.focused_selection_visible()==Some(true),"initial target not in viewport");
            let away=if focus<90{175}else{2};
            let pidl=unsafe{view.Item(away)}?;
            let shifted=unsafe{shell.SelectItem(pidl,SVSI_ENSUREVISIBLE.0 as u32|0x8000_0000)};
            unsafe{windows::Win32::System::Com::CoTaskMemFree(Some(pidl.cast()))};
            shifted?;
            drop(slot);
            let until=Instant::now()+Duration::from_millis(155);
            while Instant::now()<until {pump();thread::sleep(Duration::from_millis(6));}
            let slot=runner.slot.borrow();
            let browser=slot.as_ref().unwrap().browser.as_ref().unwrap();
            ensure!(browser.selection_paths_limit(2)==[far.to_string_lossy().to_string()],"late scroll changed the actual selection");
            ensure!(unsafe{view.GetVisibleItem(away-1,false)}.ok()==Some(away),"fixture did not reach the other end of the list");
            ensure!(browser.focused_selection_visible()==Some(false),"fixture did not scroll away from the selected row");
        }
        ensure!(!send(VERIFY_TAG,&far_request),"offscreen selection passed verification");
        wait_for("late layout lost the reveal",||send(VERIFY_TAG,&far_request))?;
        println!("Long-list target visible again after a late scroll");
        ensure!(send(COPYDATA_TAG,&start),"switch after long-list reveal refused");
        wait_for("initial folder after scroll test",||send(VERIFY_TAG,&start))?;
        // Close during the delayed-selection grace period, including the race
        // where the final selection is visible before the worker's next poll.
        use crate::explorer_forwarder::receiver_close::{CloseReceipt,Disposition};
        let directory = CloseReceipt::fixture(hwnd, VERIFY_TAG, &open);
        ensure!(send(COPYDATA_TAG,&open), "directory request refused");
        wait_for("folder before quick close", || send(VERIFY_TAG,&open))?;
        let file_receipt = CloseReceipt::fixture(hwnd, VERIFY_TAG, &select);
        let mismatch = CloseReceipt::fixture(hwnd, VERIFY_TAG, &different);
        ensure!(send(COPYDATA_TAG,&select), "file request refused");
        wait_for("selected file before quick close", || send(VERIFY_TAG,&select))?;
        unsafe { SendMessageW(hwnd,close_prompt::LAST_TAB,Some(WPARAM(0)),None); }
        ensure!(directory.disposition(true,true,true)==Disposition::Continue, "rejected close was acknowledged");
        unsafe { SendMessageW(hwnd,WM_CLOSE,None,None); }
        ensure!(!unsafe{IsWindow(Some(hwnd))}.as_bool() && runner.slot.borrow().is_none(), "fixture window did not close");
        ensure!(directory.disposition(false,true,true)==Disposition::Finish, "confirmed directory would reappear");
        ensure!(file_receipt.disposition(false,true,false)==Disposition::Finish, "quick close lost selected file confirmation");
        ensure!(mismatch.disposition(false,true,false)==Disposition::Restore, "wrong file was acknowledged");
        ensure!(directory.disposition(false,false,true)==Disposition::Restore, "changed source would be closed");
        println!("Approved close acknowledged directory and exact selection only");
        Ok(())
    }).join().map_err(|_| anyhow::anyhow!("burst fixture panicked")).and_then(|value| value);
    let until = Instant::now() + Duration::from_secs(3);
    while unsafe { CloseDesktop(desktop) } == 0 {
        ensure!(Instant::now() < until, "release private desktop: {:?}, reveal result: {result:?}", std::io::Error::last_os_error());
        thread::sleep(Duration::from_millis(20));
    }
    result
}
