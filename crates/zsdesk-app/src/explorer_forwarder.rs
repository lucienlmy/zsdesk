//! Event-driven forwarding of newly created, single-tab Explorer folder windows.
//! Visibility is leased by a separate, bounded recovery process; Shell COM can
//! block without leaving the source invisible. Existing windows are untouched.
use std::{collections::{HashMap,HashSet},path::{Path,PathBuf},sync::Arc,thread,time::{Duration,Instant}};
use anyhow::{ensure,Context,Result};
use windows::{core::{Interface,PCWSTR},Win32::{Foundation::{HWND,LPARAM,WPARAM},System::{Com::{CoCreateInstance,CoInitializeEx,CoUninitialize,CLSCTX_LOCAL_SERVER,COINIT_APARTMENTTHREADED},DataExchange::COPYDATASTRUCT,Variant::VARIANT},UI::{Shell::{IShellWindows,IWebBrowser2,IShellFolderViewDual,Folder2,ShellWindows},WindowsAndMessaging::*}}};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
mod visibility_guard;
mod wechat;
pub(crate) use wechat::message_folder as wechat_message_folder;
mod supervisor;
pub(crate) mod receiver_close;
use receiver_close::{CloseReceipt,Disposition};
pub use supervisor::Bridge;
use visibility_guard::{Connection,Event,Lease};

/// Invoke before application startup so the recovery helper does not enter the
/// normal single-instance/runtime lifecycle.
pub(crate) fn run_guard_if_requested() -> Option<Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--activate-forwarded-window")) {
        return visibility_guard::run_if_requested();
    }
    // Explorer may have foreground permission when the resident host does
    // not. This short-lived helper must never enqueue an open or start a UI.
    if let Some(receiver) = find_target(&crate::storage::config_path()).and_then(Receiver::at) {
        if args.eq(receiver.activation_id().split_whitespace().map(std::ffi::OsString::from)) {
            crate::instance::request_activation(receiver.window);
        }
    }
    Some(Ok(()))
}

static SYSTEM_SELECTIONS:std::sync::Mutex<Vec<(PathBuf,Instant)>>=std::sync::Mutex::new(Vec::new());
pub(crate) fn show_start_pin_target(pidls:&[Vec<u8>],completed:impl FnOnce(Result<()>)+Send+'static)->Result<()>{
    pin_target(pidls,false,move|r|completed(r.map(|_|())))
}
pub(crate) fn pin_target(pidls:&[Vec<u8>],taskbar:bool,completed:impl FnOnce(Result<String>)+Send+'static)->Result<()>{
    ensure!(pidls.len()==1,"需要选中一个文件夹或程序");
    let paths=zsdesk_windows::shell::file_transfer::paths_from_pidls(pidls)?;
    let path=paths.into_iter().next().context("固定目标已改变")?;
    thread::Builder::new().name("zsdesk-shell-pin".into()).spawn(move||completed(open_system_pin_folder(&path,taskbar)))?;
    Ok(())
}

fn pin_label(label:&str,taskbar:bool)->Option<bool>{
    let lower=label.split('\t').next()?.split("(&").next()?.replace(['&','“','”','「','」','"',' '],"").to_lowercase();
    match (taskbar,lower.as_str()){
        (true,"固定到任务栏"|"pintotaskbar")|(false,"固定到开始"|"固定到开始屏幕"|"固定到开始菜单"|"pintostart")=>Some(false),
        (true,"从任务栏取消固定"|"unpinfromtaskbar")|(false,"从开始取消固定"|"从开始屏幕取消固定"|"从开始菜单取消固定"|"unpinfromstart")=>Some(true),
        _=>None,
    }
}
fn pin_verb(item:&windows::Win32::UI::Shell::FolderItem,taskbar:bool)->Option<(bool,windows::Win32::UI::Shell::FolderItemVerb)>{
    let verbs=unsafe{item.Verbs()}.ok()?;
    for index in 0..unsafe{verbs.Count()}.ok()?.clamp(0,256){
        let Ok(v)=(unsafe{verbs.Item(&VARIANT::from(index))})else{continue;};
        let Ok(label)=(unsafe{v.Name()})else{continue;};
        if let Some(pinned)=pin_label(&label.to_string(),taskbar){return Some((pinned,v));}
    }
    None
}
fn open_system_pin_folder(path:&Path,taskbar:bool)->Result<String>{
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::BSTR,Win32::{Foundation::VARIANT_TRUE,System::{Com::{CoAllowSetForegroundWindow,IDispatch},Variant::InitVariantFromBuffer},
        UI::Shell::{ShellBrowserWindow,SVSI_SELECT,SVSI_FOCUSED,SVSI_ENSUREVISIBLE,SVSI_DESELECTOTHERS}}};
    let program=path.extension().is_some_and(|s|s.eq_ignore_ascii_case("exe"))&&path.is_file();
    ensure!(program||(!taskbar&&path.is_dir()),"固定目标已改变");
    let parent=path.parent().context("无法打开父目录")?;
    let name=BSTR::from_wide(&path.file_name().context("固定目标已改变")?.encode_wide().collect::<Vec<_>>());
    unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED)}.ok()?;
    let _apartment=Apartment;
    let pidl=zsdesk_windows::shell::pidl::location_pidl(&zsdesk_core::model::explorer::ShellLocation::Path(parent.into())).context("目录标识无效")?;
    let browser:IWebBrowser2=unsafe{CoCreateInstance(&ShellBrowserWindow,None,CLSCTX_LOCAL_SERVER)}?;
    let _=unsafe{CoAllowSetForegroundWindow(&browser,None)};
    // Open a dedicated system browser. The default folder/reveal registration
    // can point straight back to this file manager.
    let folder=unsafe{InitVariantFromBuffer(pidl.as_ptr().cast(),u32::try_from(pidl.len())?)}?;
    let prepare=(||->Result<Option<String>>{
        // The out-of-process Shell proxy requires valid pointers for the
        // optional VARIANT arguments, including when their value is VT_EMPTY.
        let empty=VARIANT::default();
        unsafe{browser.Navigate2(&folder,Some(&empty),Some(&empty),Some(&empty),Some(&empty))}?;
        let deadline=Instant::now()+Duration::from_secs(4);
        loop{
            if let Ok(view)=unsafe{browser.Document()}.and_then(|d|d.cast::<IShellFolderViewDual>()){
                if let Ok(current)=unsafe{view.Folder()}.and_then(|f|f.cast::<Folder2>()){
                    if unsafe{current.Self_().and_then(|i|i.Path())}.is_ok_and(|p|same_path(Path::new(&p.to_string()),parent)){
                        let item=unsafe{current.ParseName(&name)}?;
                        ensure!(same_path(Path::new(&unsafe{item.Path()}?.to_string()),path),"固定目标已改变");
                        // Ask Explorer's own item for a supported command. Do not treat
                        // a successful Invoke as confirmation, or toggle a pre-existing pin.
                        if let Some((pinned,verb))=pin_verb(&item,taskbar) {
                            if pinned {return Ok(Some(zsdesk_core::i18n::text("此项目已固定").to_owned()));}
                            if unsafe{verb.DoIt()}.is_ok(){
                                for _ in 0..6 {
                                    thread::sleep(Duration::from_millis(110));
                                    if let Ok(fresh)=unsafe{current.ParseName(&name)}{
                                        if pin_verb(&fresh,taskbar).is_some_and(|(pinned,_)|pinned){
                                            return Ok(Some(zsdesk_core::i18n::text(if taskbar{"已固定到任务栏"}else{"已固定到开始菜单"}).to_owned()));
                                        }
                                    }
                                }
                            }
                        }
                        let item=VARIANT::from(item.cast::<IDispatch>()?);
                        unsafe{view.SelectItem(&item,SVSI_SELECT.0|SVSI_FOCUSED.0|SVSI_ENSUREVISIBLE.0|SVSI_DESELECTOTHERS.0)}?;
                        break;
                    }
                }
            }
            ensure!(Instant::now()<deadline,"系统资源管理器未能打开目标目录");
            thread::sleep(Duration::from_millis(30));
        }
        Ok(None)
    })();
    match prepare{
        Ok(Some(text))=>{let _=unsafe{browser.Quit()};return Ok(text);}
        Err(error)=>{let _=unsafe{browser.Quit()};return Err(error);}
        Ok(None)=>{}
    }
    {
        let mut selections=SYSTEM_SELECTIONS.lock().unwrap_or_else(|e|e.into_inner());
        selections.retain(|(_,at)|at.elapsed()<Duration::from_secs(10));
        if selections.len()>=8{selections.remove(0);}
        selections.push((path.to_owned(),Instant::now()));
    }
    if let Err(error)=unsafe{browser.SetVisible(VARIANT_TRUE)}{let _=unsafe{browser.Quit()};return Err(error.into());}
    Ok(zsdesk_core::i18n::text(if taskbar{"未能确认固定。已在系统资源管理器中选中程序，请右键确认“固定到任务栏”。"}
       else{"未能确认固定。已在系统资源管理器中选中目标，请右键确认“固定到开始”。"}).to_owned())
}
fn explicit_system_selection(s:&Snapshot)->bool{
    let mut selections=SYSTEM_SELECTIONS.lock().unwrap_or_else(|e|e.into_inner());
    selections.retain(|(_,at)|at.elapsed()<Duration::from_secs(10));
    if let Some(index)=selections.iter().position(|(path,_)|s.selected.len()==1&&same_path(&s.selected[0],path)){
        selections.swap_remove(index);true
    }else{false}
}

pub(crate) fn same_path(a:&Path,b:&Path)->bool{
    use std::os::windows::ffi::OsStrExt;
    let units=|p:&Path|p.as_os_str().encode_wide().map(|v|if v==47{92}else{v}).collect::<Vec<_>>();
    let mut a=units(a);let mut b=units(b);while a.len()>3&&a.last()==Some(&92){a.pop();}while b.len()>3&&b.last()==Some(&92){b.pop();}
    (unsafe{windows::Win32::Globalization::CompareStringOrdinal(&a,&b,true)})==windows::Win32::Globalization::CSTR_EQUAL
}
pub fn owns_integration(profile:&Path)->bool{
    use zsdesk_windows::integration;
    std::path::absolute(profile).ok().zip(std::path::absolute(crate::storage::config_path()).ok()).is_some_and(|(a,b)|same_path(&a,&b))
        && std::env::current_exe().is_ok_and(|exe|integration::owns_folder_integration(&exe))
}
/// A permanent folder registration and its separate forwarding switch own
/// the resident listener even when the last file window closes.
pub(crate) fn permanent_enabled(profile:&Path)->bool{
    !crate::edition::desktop_only() && owns_integration(profile)
        && crate::storage::load(profile).is_ok_and(|session|session.ui.forward_unhandled_windows)
}
fn forwarding_policy(registered:bool,window_open:bool,permanent:bool,temporary:bool)->bool{
    if registered{permanent}else{window_open&&temporary}
}
pub(crate) fn enabled(profile:&Path)->bool{
    !crate::edition::desktop_only()&&crate::storage::load(profile).is_ok_and(|session|
        forwarding_policy(owns_integration(profile),find_target(profile).is_some(),session.ui.forward_unhandled_windows,session.ui.forward_while_running))
}
struct Apartment;
impl Drop for Apartment{fn drop(&mut self){unsafe{CoUninitialize();}}}
#[derive(Clone)]
struct Snapshot{window:HWND,pid:u32,folder:PathBuf,selected:Vec<PathBuf>,browser:IWebBrowser2,this_pc:bool,loading:bool}
impl Snapshot{
    fn namespace(&self)->Option<zsdesk_core::model::explorer::ShellLocation>{
        use zsdesk_core::model::explorer::ShellLocation;
        if self.this_pc { return Some(ShellLocation::ThisPc); }
        zsdesk_windows::shell::is_recycle_bin_name(&self.folder.to_string_lossy()).then(||ShellLocation::Shell {
            parsing_name:"shell:RecycleBinFolder".into(), title:zsdesk_core::i18n::text("回收站").into(), pidl:None
        })
    }
    fn open_tag(&self)->usize{
        if self.namespace().is_some() {crate::instance::OPEN_MAGIC} else {crate::reveal::COPYDATA_TAG}
    }
    fn verification<'a>(&self, bytes:&'a [u8])->(usize,&'a [u8]){
        if self.this_pc { (crate::reveal::VERIFY_THIS_PC,&[]) }
        else if self.namespace().is_some() { (crate::reveal::VERIFY_RECYCLE_BIN,&[]) }
        else { (crate::reveal::VERIFY_TAG,bytes) }
    }
    fn same_location(&self,other:&Self)->bool{self.window==other.window&&self.pid==other.pid&&self.this_pc==other.this_pc&&same_path(&self.folder,&other.folder)}
    fn equivalent(&self,other:&Self)->bool{self.window==other.window&&self.pid==other.pid&&self.this_pc==other.this_pc&&same_path(&self.folder,&other.folder)
        && self.selected.len()==other.selected.len()&&self.selected.iter().all(|a|other.selected.iter().any(|b|same_path(a,b)))}
}
struct Snapshots{views:Vec<Snapshot>,multiple:HashSet<isize>}
const E_PENDING:windows::core::HRESULT=windows::core::HRESULT(0x8000000au32 as i32);
fn supported_source(folder:&Path,selected:&[PathBuf])->bool {
    if folder.is_absolute() {
        return selected.iter().all(|item|item.parent().is_some_and(|p|same_path(p,folder)));
    }
    let name=folder.to_string_lossy();
    selected.is_empty() && (name.eq_ignore_ascii_case("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}")
        || zsdesk_windows::shell::is_recycle_bin_name(&name))
}

fn read_snapshot(browser:&IWebBrowser2,window:HWND,pid:u32)->windows::core::Result<Snapshot>{
    snapshot_for_handoff(browser,window,pid,None)
}
fn snapshot_for_handoff(browser:&IWebBrowser2,window:HWND,pid:u32,observing:Option<bool>)->windows::core::Result<Snapshot>{
    let busy=unsafe{browser.Busy()}.is_ok_and(|busy|busy.as_bool());
    if busy && observing.is_none(){return Err(E_PENDING.into());}
    // Document.SelectedItems can still be empty while the active DefView
    // already has the /select target. Prefer the live view and fall back to
    // Automation on providers that do not expose IShellBrowser.
    let (folder,selected)=match native_folder_location(browser,window) {
        Ok((folder,selected)) if folder.is_absolute() && selected.is_empty()=>{
            // During startup the two interfaces may publish in either order.
            // Only supplement a selection for the very same physical folder.
            let items=automation_location(browser).ok()
                .filter(|(other,items)|same_path(&folder,other)&&supported_source(&folder,items))
                .map(|(_,items)|items).unwrap_or_default();
            (folder,items)
        }
        Ok(view)=>view,
        Err(_)=>{
            let (folder,selected)=automation_location(browser)?;
            if !supported_source(&folder,&selected){return Err(E_PENDING.into());}
            (folder,selected)
        }
    };
    // A fast /select can be visible only during enumeration, including AFTER
    // the mask was acknowledged. This evidence may be remembered, never sent
    // or used for a close until the source is read again and no longer busy.
    if busy && !wechat::can_observe_loading(observing,&folder,&selected){return Err(E_PENDING.into());}
    let this_pc=folder.to_string_lossy().eq_ignore_ascii_case("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}");
    Ok(Snapshot{window,pid,folder,selected,browser:browser.clone(),this_pc,loading:busy})
}

fn automation_location(browser:&IWebBrowser2)->windows::core::Result<(PathBuf,Vec<PathBuf>)>{
    let view=unsafe{browser.Document()?}.cast::<IShellFolderViewDual>()?;
    let folder=unsafe{view.Folder()?}.cast::<Folder2>()?;
    let folder=PathBuf::from(unsafe{folder.Self_()?.Path()?}.to_string());
    let items=unsafe{view.SelectedItems()?};let count=unsafe{items.Count()?};
    if !(0..=128).contains(&count){return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80070057u32 as i32)));}
    let mut selected=Vec::with_capacity(count as usize);
    for i in 0..count{selected.push(PathBuf::from(unsafe{items.Item(&VARIANT::from(i))?.Path()?}.to_string()));}
    Ok((folder,selected))
}

// Automation can publish a known-folder GUID or an unavailable Document
// while the native folder view already has the filesystem path and selection.
fn native_folder_location(browser:&IWebBrowser2,window:HWND)->windows::core::Result<(PathBuf,Vec<PathBuf>)>{
    use windows::Win32::{System::Com::{CoTaskMemFree,IServiceProvider},
        UI::Shell::{IFolderView2,IPersistFolder2,IShellBrowser,SHGetNameFromIDList,
            SID_STopLevelBrowser,SIGDN_FILESYSPATH,SVGIO_SELECTION}};
    use zsdesk_windows::shell::file_transfer;
    let provider=browser.cast::<IServiceProvider>()?;
    let shell:IShellBrowser=unsafe{provider.QueryService(&SID_STopLevelBrowser)}?;
    let view=unsafe{shell.QueryActiveShellView()}?;
    if unsafe{GetAncestor(view.GetWindow()?,GA_ROOT)}!=window { return Err(E_PENDING.into()); }
    let folder_view=view.cast::<IFolderView2>()?;
    let persist:IPersistFolder2=unsafe{folder_view.GetFolder()}?;
    let pidl=unsafe{persist.GetCurFolder()}?;
    if pidl.is_null(){return Err(E_PENDING.into());}
    // An empty PIDL denotes the merged virtual desktop, not the user directory.
    let path=if unsafe{(*pidl).mkid.cb}==0 {Err(E_PENDING.into())}
        else {unsafe{SHGetNameFromIDList(pidl,SIGDN_FILESYSPATH)}.or_else(|_|
            unsafe{SHGetNameFromIDList(pidl,windows::Win32::UI::Shell::SIGDN_DESKTOPABSOLUTEPARSING)})};
    unsafe{CoTaskMemFree(Some(pidl.cast()))};
    let path=path?;
    let folder=unsafe{path.to_string()}.map(PathBuf::from);
    unsafe{CoTaskMemFree(Some(path.0.cast()))};
    let folder=folder?;
    let count=unsafe{folder_view.ItemCount(SVGIO_SELECTION)}?;
    if !(0..=128).contains(&count) { return Err(E_PENDING.into()); }
    let selected=if count==0 {Vec::new()} else {file_transfer::selected_paths(&view)?};
    if selected.len()!=count as usize || !supported_source(&folder,&selected) { return Err(E_PENDING.into()); }
    Ok((folder,selected))
}
fn snapshots(shell:&IShellWindows)->Result<Snapshots>{
    snapshots_for(shell,None)
}
fn snapshots_for(shell:&IShellWindows,requested:Option<&HashMap<isize,bool>>)->Result<Snapshots>{
    let mut result=Vec::new();let mut counts=HashMap::new();
    let explorer=PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(||r"C:\Windows".into())).join("explorer.exe");
    for index in 0..unsafe{shell.Count()?}.clamp(0,128){
        let Ok(dispatch)=(unsafe{shell.Item(&VARIANT::from(index))})else{continue;};
        let Ok(browser)=dispatch.cast::<IWebBrowser2>()else{continue;};
        let Ok(handle)=(unsafe{browser.HWND()})else{continue;};
        let window=unsafe{GetAncestor(HWND(handle.0 as*mut _),GA_ROOT)};
        if requested.is_some_and(|windows|!windows.contains_key(&(window.0 as isize))){continue;}
        *counts.entry(window.0 as isize).or_insert(0usize)+=1;
        if !unsafe{browser.FullName()}.is_ok_and(|name|same_path(Path::new(&name.to_string()),&explorer)){continue;}
        if let Some(identity)=visibility_guard::identity(window) {
            let observing=requested.and_then(|windows|windows.get(&(window.0 as isize))).copied();
            if let Ok(snapshot)=snapshot_for_handoff(&browser,window,identity.pid,observing){result.push(snapshot);}
        }
    }
    let multiple=counts.iter().filter_map(|(window,count)|(*count>1).then_some(*window)).collect();
    result.retain(|snapshot|counts.get(&(snapshot.window.0 as isize))==Some(&1));Ok(Snapshots{views:result,multiple})
}
#[cfg(test)]fn windows(shell:&IShellWindows)->Result<Vec<Snapshot>>{Ok(snapshots(shell)?.views)}
fn find_target(profile:&Path)->Option<HWND>{
    let property=crate::instance::property(profile);let mut previous=None;
    while let Ok(hwnd)=unsafe{FindWindowExW(None,previous,windows::core::w!("ZSDesk.Native.Explorer"),None)}{
        previous=Some(hwnd);if unsafe{GetPropW(hwnd,PCWSTR(property.as_ptr()))}.0 as usize==1{return Some(hwnd);}
    }None
}
fn send_with_budget(window:HWND,tag:usize,packet:&[u8],milliseconds:u32)->bool{
    let data=COPYDATASTRUCT{dwData:tag,cbData:packet.len()as u32,lpData:packet.as_ptr()as*mut _};let mut response=0;
    unsafe{SendMessageTimeoutW(window,WM_COPYDATA,WPARAM(0),LPARAM(&data as*const _ as isize),SMTO_ABORTIFHUNG,milliseconds,Some(&mut response))}.0!=0&&response==1
}
#[cfg(test)]fn send(window:HWND,tag:usize,packet:&[u8])->bool{send_with_budget(window,tag,packet,500)}
#[cfg(test)]
fn forward(profile:&Path,executable:&Path,snapshot:&Snapshot)->Result<()>{
    let packet=packet(snapshot)?;
    if find_target(profile).is_none(){
        use std::os::windows::process::CommandExt;
        let mut command=std::process::Command::new(executable);
        command.args(launch_arguments(profile,&snapshot.folder,&snapshot.selected,snapshot.this_pc)?);
        command
            .creation_flags(0x08000000).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?;
    }
    let deadline=Instant::now()+Duration::from_secs(8);
    let target=loop{if let Some(target)=find_target(profile){break target;}ensure!(Instant::now()<deadline,"文件管理窗口未就绪");thread::sleep(Duration::from_millis(50));};
    ensure!(send(target,snapshot.open_tag(),&packet),"目标窗口未接受文件位置请求");
    let deadline=Instant::now()+Duration::from_secs(4);
    let (tag,body)=snapshot.verification(&packet);
    while !send(target,tag,body){ensure!(Instant::now()<deadline,"导航或选中状态未确认，保留系统窗口");thread::sleep(Duration::from_millis(75));}
    // A fresh snapshot prevents closing a window the user has already navigated
    // elsewhere, turned into multiple tabs, or placed behind a modal dialog.
    let shell:IShellWindows=unsafe{CoCreateInstance(&ShellWindows,None,CLSCTX_LOCAL_SERVER)}?;
    let latest=windows(&shell)?.into_iter().find(|item|item.window==snapshot.window).context("来源窗口状态已改变")?;
    ensure!(snapshot.equivalent(&latest)&&unsafe{IsWindowEnabled(snapshot.window)}.as_bool(),"来源窗口已改变，保留系统窗口");
    let foreground=unsafe{GetForegroundWindow()}==snapshot.window;
    if foreground{crate::instance::request_activation(target);}
    unsafe{snapshot.browser.Quit()}?;Ok(())
}

// Shell may first publish its startup folder with an empty selection.
const EMPTY_STABLE_MS:u64=1800;
const MAX_EMPTY_OBSERVATION_MS:u64=6000;
// Reserve enough of the fixed lease for a busy destination to acknowledge.
const EMPTY_VERIFY_BUDGET_MS:u64=1000;
const SELECTED_OBSERVATION_MS:u64=450;
const SELECTION_STABLE_MS:u64=150;
const CLOSE_RESERVE_MS:u64=120;
#[derive(Clone,Copy,PartialEq,Eq)]
struct Receiver { window:HWND, thread:u32, pid:u32 }
impl Receiver {
    fn at(window:HWND)->Option<Self>{
        let mut pid=0;
        let thread=unsafe{GetWindowThreadProcessId(window,Some(&mut pid))};
        (thread!=0 && pid!=0).then_some(Self{window,thread,pid})
    }
    fn activation_id(self) -> String {
        format!("{} {} {}", self.pid, self.thread, self.window.0 as usize)
    }
    fn still_registered(self,profile:&Path)->bool{
        Self::at(self.window)==Some(self) && unsafe{GetPropW(self.window,PCWSTR(crate::instance::property(profile).as_ptr()))}.0 as usize==1
    }
}
struct Candidate {
    lease: Lease,
    prepared_at:u64,
    wechat:bool,
    selection:wechat::Selection,
    supported_at:Option<u64>,
    displayed_at:Option<u64>,
    hidden: bool,
    activation_launched: bool,
    ready_at: Option<u64>,
    first: Option<Snapshot>,
    observed: Option<(Snapshot, u64)>,
    sent: Option<(Receiver, Snapshot, Arc<CloseReceipt>)>,
    confirmed: bool,
    launched: bool,
    committed: bool,
}
impl Candidate {
    fn new(lease: Lease) -> Self {
        Self {
            prepared_at:lease.started,wechat:lease.wechat,selection:Default::default(),supported_at:None,displayed_at:None,
            lease, hidden: false, activation_launched: false, ready_at: None, first: None,
            observed: None, sent: None, confirmed: false, launched: false, committed: false,
        }
    }
    fn observe_source(&mut self, snapshot:&mut Snapshot,stamp:u64){
        self.supported_at.get_or_insert(stamp);
        self.wechat=self.lease.wechat||wechat::message_folder(&snapshot.folder);
        if self.wechat{
            self.selection.observe(&snapshot.folder,&mut snapshot.selected,stamp);
        }else{
            self.selection.forget();
        }
    }
}

// Shared by all newly detected Explorer HWNDs for this profile. A burst can
// start the UI once, but every source still needs its own verified handoff.
#[derive(Default)]
struct Dispatch {
    opening_until: u64,
    recent: Option<(Receiver, u64, Vec<u8>)>,
}
impl Dispatch {
    fn start_once(&mut self, now: u64, deadline: u64, launch: impl FnOnce() -> Result<()>) -> Result<()> {
        if now >= self.opening_until {
            launch()?;
            self.opening_until = deadline;
        }
        Ok(())
    }
    fn deliver(&mut self, peer: Receiver, now: u64, bytes: &[u8], send: impl FnOnce() -> bool) -> bool {
        self.opening_until = 0;
        if self.recent.as_ref().is_some_and(|(previous, at, packet)|
            *previous == peer && now.saturating_sub(*at) < 500 && packet == bytes)
        {
            return true;
        }
        if !send() { return false; }
        self.recent = Some((peer, now, bytes.to_vec()));
        true
    }
}

fn packet(snapshot:&Snapshot)->Result<Vec<u8>>{
    if let Some(location) = snapshot.namespace(){Ok(serde_json::to_vec(&(Some(location),None::<String>))?)}
    else{crate::reveal::encode(&snapshot.folder,&snapshot.selected).context("文件位置请求超出支持范围")}
}
pub(super) fn launch_arguments(profile:&Path,folder:&Path,selected:&[PathBuf],this_pc:bool)->Result<Vec<std::ffi::OsString>>{
    let mut args=vec!["--profile-dir".into(),profile.parent().context(zsdesk_core::i18n::text("配置目录缺失"))?.as_os_str().to_owned()];
    if zsdesk_windows::shell::is_recycle_bin_name(&folder.to_string_lossy()) {
        ensure!(selected.is_empty(), "回收站接管不支持文件选择");
        // Open in the existing profile, even if another request wins startup.
        args.push("shell:RecycleBinFolder".into());
    } else if this_pc{
        args.push("--this-pc".into());
    }else{
        ensure!(selected.iter().all(|item|item.parent().is_some_and(|parent|same_path(parent,folder))),"定位文件不在请求的目录中");
        if let [item]=selected {args.extend(["--select".into(),item.as_os_str().to_owned()]);}
        else{args.push(folder.as_os_str().to_owned());}
    }
    Ok(args)
}
fn start_target(profile:&Path,snapshot:&Snapshot)->Result<()>{
    use std::os::windows::process::CommandExt;
    let args=launch_arguments(profile,&snapshot.folder,&snapshot.selected,snapshot.this_pc)?;
    if crate::runtime::enqueue_local(profile, args.clone())? { return Ok(()); }
    std::process::Command::new(std::env::current_exe()?).args(args)
        .creation_flags(0x08000000).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?;
    Ok(())
}
fn can_deliver(stable_since:u64,now:u64,has_selection:bool)->bool{
    has_selection || now.saturating_sub(stable_since)>=EMPTY_STABLE_MS
}
fn display_ready(stable:u64,now:u64,selected:bool,filesystem:bool,wechat:bool)->bool{
    // Selection settlement governs retiring the source, never how long we
    // keep a verified filesystem destination from the user.
    can_deliver(stable,now,selected)||(filesystem&&(wechat||now.saturating_sub(stable)>=120))
}
#[cfg(test)]
pub(crate) fn first_wechat_packet(folder:&Path,item:&Path)->Result<Vec<u8>>{
    let mut memory=wechat::Selection::default();
    let mut before=vec![item.to_owned()];
    memory.observe(folder,&mut before,859);
    let mut after=Vec::new();
    memory.observe(folder,&mut after,945);
    ensure!(memory.recovered&&display_ready(945,945,!after.is_empty(),true,true),"first selection was lost");
    crate::reveal::encode(folder,&after).context("encode recovered selection")
}
fn close_due(deadline:u64,now:u64,ready:u64,stable:u64,has_selection:bool)->bool{
    if now<ready || now<stable || now.saturating_add(CLOSE_RESERVE_MS)>deadline{return false;}
    if has_selection{
        return now-ready>=SELECTED_OBSERVATION_MS && now-stable>=SELECTION_STABLE_MS;
    }
    // Once the stable folder has been delivered, keep its source available
    // for a delayed file selection without consuming the confirmation budget.
    let confirm_after=ready.saturating_add(MAX_EMPTY_OBSERVATION_MS)
        .min(deadline.saturating_sub(EMPTY_VERIFY_BUDGET_MS));
    can_deliver(stable,now,false) && now>=confirm_after
}
fn verification_budget(deadline:u64,now:u64)->Option<u32>{
    let remaining=deadline.saturating_sub(now).saturating_sub(CLOSE_RESERVE_MS);
    (remaining>0).then_some(remaining.min(350) as u32)
}
// Delivery is independent of the longer observation for a delayed /select.
// Early confirmation is valid only while the exact source snapshot is unchanged.
fn needs_confirmation(confirmed: bool, selected: bool, due: bool) -> bool {
    !confirmed && (!selected || due)
}
fn activate_from_source(profile:&Path,snapshot:&Snapshot,target:HWND,launched:&mut bool)->Result<bool>{
    if unsafe{GetForegroundWindow()}==target{return Ok(true);}
    if unsafe{GetForegroundWindow()}!=snapshot.window||!unsafe{IsWindowEnabled(target)}.as_bool(){return Ok(false);}
    crate::instance::request_activation_with_budget(target, 120);
    if unsafe{GetForegroundWindow()}==target{return Ok(true);}
    if !*launched && find_target(profile)==Some(target){
        // Only delegate activation. Replaying a previously accepted command
        // can reset selection, steal focus back or create an independent UI.
        use windows::{core::BSTR,Win32::UI::Shell::IShellDispatch2};
        let view=unsafe{snapshot.browser.Document()}?.cast::<IShellFolderViewDual>()?;
        let shell=unsafe{view.Application()}?.cast::<IShellDispatch2>()?;
        let executable=std::env::current_exe()?;
        let Some(receiver) = Receiver::at(target) else { return Ok(false); };
        let arguments = format!("--activate-forwarded-window {}", receiver.activation_id());
        if unsafe{GetForegroundWindow()}!=snapshot.window || find_target(profile)!=Some(target){return Ok(false);}
        unsafe{shell.ShellExecute(&BSTR::from(executable.to_string_lossy().as_ref()),&VARIANT::from(BSTR::from(arguments.as_str())),
            &VARIANT::default(),&VARIANT::from(BSTR::from("open")),&VARIANT::from(1i32))}?;*launched=true;
    }Ok(false)
}
fn update_candidate(profile:&Path,guard:&Connection,dispatch:&mut Dispatch,candidate:&mut Candidate,snapshot:&Snapshot)->Result<()>{
    if snapshot.loading || !candidate.hidden || candidate.committed {
        // Only a supported snapshot followed by the guard acknowledgement
        // grants permission to navigate or close a source window.
        return Ok(());
    }
    ensure!(guard.active(&candidate.lease),"来源窗口隐藏租约已结束");
    if explicit_system_selection(snapshot){guard.restore(candidate.lease.id);return Ok(());}
    ensure!(snapshot.pid==candidate.lease.identity.pid&&snapshot.window.0 as isize==candidate.lease.identity.window
        &&visibility_guard::matches_identity(&candidate.lease.identity),"来源窗口身份已改变");
    ensure!(unsafe{IsWindowEnabled(snapshot.window)}.as_bool()&&!visibility_guard::shift_down(),"来源窗口已中断接管");
    let stamp=visibility_guard::now();
    // Explorer can initialize its default location before applying the
    // requested path. While masked, treat that navigation as preparation.
    if candidate.first.as_ref().is_none_or(|first|!first.same_location(snapshot)){
        candidate.first=Some(snapshot.clone());candidate.ready_at=Some(stamp);candidate.observed=None;
    }
    let ready=*candidate.ready_at.get_or_insert(stamp);
    if candidate.observed.as_ref().is_none_or(|(last,_)|!last.equivalent(snapshot)){
        candidate.observed=Some((snapshot.clone(),stamp));
    }
    let stable = candidate.observed.as_ref().map_or(stamp, |(_, at)| *at);
    let selected = !snapshot.selected.is_empty();
    let unchanged = candidate.sent.as_ref().is_some_and(|(_, sent, _)| sent.equivalent(snapshot));
    if !unchanged { candidate.confirmed = false; }
    // Show an ordinary directory promptly, while still observing the source
    // for late selections. Never display a transient startup namespace early.
    if !display_ready(stable,stamp,selected,snapshot.folder.is_absolute(),candidate.wechat){return Ok(());}
    if candidate.wechat && !selected && candidate.sent.as_ref().is_some_and(|(_,sent,_)|
        sent.same_location(snapshot)&&!sent.selected.is_empty()){
        // A cleared intermediate view cannot downgrade a file verification
        // to a folder-only success. Leave the source recoverable on timeout.
        return Ok(());
    }

    let (receiver,closed) = match &candidate.sent {
        Some((peer, _, receipt)) => {
            let action=receipt.disposition(peer.still_registered(profile),unchanged,candidate.confirmed);
            ensure!(action!=Disposition::Restore,"接收窗口已退出或目标已改变，未能确认转发，保留系统窗口");
            (*peer,action==Disposition::Finish)
        }
        None => match find_target(profile).and_then(Receiver::at) {
            Some(peer) => (peer,false),
            None => {
                ensure!(owns_integration(profile), "临时接管已结束，系统窗口保持打开");
                dispatch.start_once(stamp, candidate.lease.deadline, || start_target(profile, snapshot))?;
                candidate.launched = true;
                return Ok(());
            }
        },
    };

    // An intentional close ends the wait for a delayed /select. It cannot
    // authorize a different source, an unverified open or a late commit.
    let due = closed || close_due(candidate.lease.deadline, stamp, ready, stable, selected);
    if closed { candidate.confirmed=true; }
    if !unchanged || needs_confirmation(candidate.confirmed, selected, due) {
        let bytes = packet(snapshot)?;
        let Some(budget) = verification_budget(candidate.lease.deadline, visibility_guard::now()) else { return Ok(()); };
        ensure!(guard.active(&candidate.lease), "来源窗口已恢复");
        let target = receiver.window;
        if !unchanged {
            let (tag,body)=snapshot.verification(&bytes);
            let receipt=CloseReceipt::watch(receiver,tag,body);
            if !dispatch.deliver(receiver, stamp, &bytes, || {
                send_with_budget(target, snapshot.open_tag(), &bytes, budget.min(120))
            }) { return Ok(()); }
            candidate.sent = Some((receiver, snapshot.clone(),receipt));
            candidate.displayed_at.get_or_insert_with(visibility_guard::now);
            if candidate.lease.foreground || unsafe { GetForegroundWindow() } == snapshot.window {
                let _ = activate_from_source(profile, snapshot, target, &mut candidate.activation_launched);
            }
        }
        if needs_confirmation(candidate.confirmed, selected, due) {
            let (tag, body) = snapshot.verification(&bytes);
            let Some(ms) = verification_budget(candidate.lease.deadline, visibility_guard::now()) else { return Ok(()); };
            candidate.confirmed = send_with_budget(target, tag, body, if due { ms } else { ms.min(60) });
        }
    }
    // A confirmed directory remains delivered if the user switches tabs during
    // the six-second observation. A late selection requires fresh confirmation.
    if due && candidate.confirmed && guard.active(&candidate.lease) {
        let mut latest = match read_snapshot(&snapshot.browser, snapshot.window, snapshot.pid) {
            Ok(latest) => latest,
            Err(_) => { candidate.observed = None; return Ok(()); }
        };
        candidate.observe_source(&mut latest,visibility_guard::now());
        if !snapshot.equivalent(&latest) {
            candidate.confirmed = false;
            candidate.observed = Some((latest, visibility_guard::now()));
            return Ok(());
        }
        let registered=receiver.still_registered(profile);
        let accepted=candidate.sent.as_ref().is_some_and(|(_,sent,receipt)|
            sent.equivalent(&latest) && receipt.disposition(registered,true,candidate.confirmed)!=Disposition::Restore);
        if accepted && guard.active(&candidate.lease) {
            guard.commit(&candidate.lease)?;
            candidate.committed = true;
        }
    }
    Ok(())
}

fn run_forwarder(profile:PathBuf,signal:Arc<supervisor::Progress>){
    if unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED)}.is_err(){return;}let _apartment=Apartment;
    let _cancellation=signal.enable_cancellation();
    let mut shell:Option<IShellWindows>=None;let mut guard:Option<Connection>=None;
    let mut candidates=std::collections::BTreeMap::<u64,Candidate>::new();let mut enabled=false;
    let mut dispatch=Dispatch::default();
    let mut refresh=Instant::now()-Duration::from_secs(3);let mut heartbeat=Instant::now();let mut forwarded=0u64;
    while signal.pulse(){
        if refresh.elapsed()>=Duration::from_secs(2){
            enabled=self::enabled(&profile);
            if signal.stopped(){break;}
            refresh=Instant::now();
            if !enabled{guard.take();shell=None;candidates.clear();write_status(&profile,false,forwarded,None,None);}
            else if guard.is_none(){
                match Connection::spawn().and_then(|connection|{connection.enable(true)?;Ok(connection)}){
                    Ok(connection)=>{write_status(&profile,true,forwarded,None,Some(connection.pid()));guard=Some(connection);},
                    Err(error)=>write_status(&profile,false,forwarded,Some(&format!("{error:#}")),None),
                }
            }
        }
        // A temporary session must not reopen ZSDesk after its last window closes.
        if enabled&&find_target(&profile).is_none()&&!owns_integration(&profile){
            enabled=false;guard.take();shell=None;candidates.clear();write_status(&profile,false,forwarded,None,None);
        }
        if enabled{
            let beat=heartbeat.elapsed()>=Duration::from_millis(250);
            if guard.as_mut().is_some_and(|g|g.exited()||(beat&&g.heartbeat().is_err())){
                guard.take();shell=None;candidates.clear();
                let reason="窗口可见性守护已断开，正在重新连接";
                write_status(&profile,false,forwarded,Some(reason),None);
                crate::window::diagnostics::record("explorer-forwarding","guard-disconnected",None);
                // Keep the two-second retry cadence if startup itself fails.
            }
            if let Some(guard)=&guard{
                if beat{heartbeat=Instant::now();}
                for event in guard.events(){match event{
                    Event::Prepared(lease)=>{candidates.insert(lease.id,Candidate::new(lease));},
                    Event::Hidden(lease)=>{if let Some(candidate)=candidates.get_mut(&lease.id){candidate.lease=lease;candidate.hidden=true;}},
                    Event::Closed{lease}=>{
                        if let Some(done)=candidates.remove(&lease){
                            let count=done.sent.as_ref().map(|(_,s,_)|s.selected.len()).unwrap_or(0);
                            let elapsed=visibility_guard::now().saturating_sub(done.prepared_at);
                            let hidden_at=done.lease.started.saturating_sub(done.prepared_at);
                            let ready=done.supported_at.map(|at|at.saturating_sub(done.prepared_at));
                            let delivered=done.displayed_at.map(|at|at.saturating_sub(done.prepared_at));
                            let selected_at=done.selection.first_file_at.map(|at|at.saturating_sub(done.prepared_at));
                            crate::window::diagnostics::record("explorer-forwarding",
                                &format!("source-closed selected={count} cold={} mask_ms={hidden_at} elapsed_ms={elapsed} wechat={} origin_hint={} ready_ms={ready:?} accepted_ms={delivered:?} first_count={:?} first_file_ms={selected_at:?} recovered={}",
                                    done.launched,done.wechat,done.lease.wechat,done.selection.first_count,done.selection.recovered),None);
                        }
                        forwarded+=1;write_status(&profile,true,forwarded,None,Some(guard.pid()));
                    },
                    Event::Restored{lease,reason}=>{
                        let Some(candidate)=candidates.remove(&lease) else { continue; };
                        if !candidate.hidden {
                            if reason=="lease-expired-or-interrupted"||reason=="preparation-expired"{
                                crate::window::diagnostics::record("explorer-forwarding","source-not-ready-or-interrupted",None);
                            }
                            continue;
                        }
                        let stage=match candidate {
                            c if c.committed=>"waiting-for-source-close",
                            c if c.confirmed=>"observing-late-selection",
                            c if c.sent.is_some()=>"waiting-for-destination-confirmation",
                            c if c.launched=>"waiting-for-destination-window",
                            c if c.first.is_some()=>"waiting-for-stable-target",
                            _=>"waiting-for-source-folder",
                        };
                        let error=format!("系统窗口已恢复：{reason} ({stage})");
                        write_status(&profile,true,forwarded,Some(&error),Some(guard.pid()));
                        crate::window::diagnostics::record("explorer-forwarding",&error,None);
                    },
                }}
                // The pipe reader can retire a lease before this worker receives
                // its terminal event. Keep its stage for diagnostics, but never
                // use an inactive lease for navigation or closing.
                candidates.retain(|_,c|visibility_guard::now()<c.lease.deadline.saturating_add(1000));
                // No idle Shell COM enumeration. Each burst starts with
                // a fresh collection, including after sleep or a Shell restart.
                if !candidates.is_empty(){
                    if shell.is_none(){shell=unsafe{CoCreateInstance::<_,IShellWindows>(&ShellWindows,None,CLSCTX_LOCAL_SERVER)}.ok();}
                    let requested:HashMap<_,_>=candidates.values().filter(|c|!c.committed && guard.active(&c.lease))
                        .map(|c|(c.lease.identity.window,c.lease.wechat)).collect();
                    if let Some(value)=shell.as_ref().filter(|_|!requested.is_empty()){match snapshots_for(value,Some(&requested)){
                        Ok(mut batch)=>{
                            if signal.stopped(){break;}
                            let mut cancel=Vec::new();
                            for(id,candidate)in &mut candidates{
                                if !requested.contains_key(&candidate.lease.identity.window)||!guard.active(&candidate.lease){continue;}
                                if batch.multiple.contains(&candidate.lease.identity.window){cancel.push((*id,"多标签系统窗口保持独立".to_owned()));continue;}
                                if let Some(snapshot)=batch.views.iter_mut().find(|view|view.window.0 as isize==candidate.lease.identity.window){
                                    if snapshot.pid!=candidate.lease.identity.pid{continue;}
                                    // The first usable snapshot can be the only one with the item.
                                    // Capture it before waiting for the guard's acknowledgement.
                                    candidate.observe_source(snapshot,visibility_guard::now());
                                    if snapshot.loading {
                                        candidate.observed=None;
                                        candidate.confirmed=false;
                                        continue;
                                    }
                                    if !candidate.hidden {
                                        // A successful snapshot identifies a supported folder.
                                        // Wait for the guard's acknowledgement before dispatch.
                                        if snapshot.pid==candidate.lease.identity.pid && supported_source(&snapshot.folder,&snapshot.selected) {
                                            let _=guard.hide_supported(*id);
                                        }
                                        continue;
                                    }
                                    if let Err(error)=update_candidate(&profile,guard,&mut dispatch,candidate,snapshot){cancel.push((*id,format!("{error:#}")));}
                                }else{
                                    // A single busy enumeration breaks continuous stability.
                                    // Keep the first-seen time unless the folder actually changes.
                                    candidate.observed=None;
                                }
                            }
                            for(id,error)in cancel{guard.restore(id);candidates.remove(&id);write_status(&profile,true,forwarded,Some(&error),Some(guard.pid()));crate::window::diagnostics::record("explorer-forwarding",&error,None);}
                        },
                        Err(error)=>{
                            // Reconnect on the next pass within the original deadlines.
                            // Never replay a sent request or extend an existing lease.
                            shell=None;
                            for candidate in candidates.values_mut(){candidate.observed=None;}
                            crate::window::diagnostics::record("explorer-forwarding","shell-reconnect",
                                error.downcast_ref::<windows::core::Error>().map(|e|e.code().0));
                        },
                    }}
                }
            }
        }
        if candidates.is_empty() { shell=None;dispatch = Dispatch::default(); }
        // Each pass crosses process boundaries. Once a folder is
        // confirmed we only need to catch a late /select, not poll at 200 Hz.
        let interval = if candidates.is_empty() { 25 }
            else if candidates.values().any(|c| !c.hidden && visibility_guard::now().saturating_sub(c.prepared_at)<c.lease.paint_budget()) { 15 }
            else if candidates.values().all(|c| !c.hidden && visibility_guard::now().saturating_sub(c.lease.started)>1000) { 250 }
            else if candidates.values().all(|c| !c.hidden || c.confirmed || c.committed) { 80 }
            else { 20 };
        thread::sleep(Duration::from_millis(interval));
    }
    // Dropping the connection requests restoration before the helper
    // exits; a host crash is independently detected by that helper.
    drop(guard);
}
fn write_status(profile:&Path,active:bool,forwarded:u64,error:Option<&str>,guard_pid:Option<u32>){
    if let Ok(bytes)=serde_json::to_vec(&serde_json::json!({"schema":2,"pid":std::process::id(),"active":active,"forwarded":forwarded,
        "last_error":error,"visibility_guard_pid":guard_pid,"maximum_hidden_ms":visibility_guard::LEASE_MS,
        "maximum_prepare_ms":visibility_guard::PREPARE_MS,"first_paint_ms":visibility_guard::FIRST_PAINT_MS,"wechat_paint_ms":visibility_guard::WECHAT_PAINT_MS,"wechat_display_wait_ms":0,"selection_settle_ms":EMPTY_STABLE_MS,
        "empty_observation_ms":MAX_EMPTY_OBSERVATION_MS,"empty_verify_budget_ms":EMPTY_VERIFY_BUDGET_MS,"selected_observation_ms":SELECTED_OBSERVATION_MS,
        "selection_stable_ms":SELECTION_STABLE_MS,"minimum_close_budget_ms":CLOSE_RESERVE_MS})){
        let _=crate::quick_search::control::atomic_write(&profile.with_file_name("explorer-forwarding-status.json"),&bytes);
    }
}

#[cfg(test)] mod tests{
    use super::*;
    #[test]fn filesystem_snapshots_require_direct_children_and_a_supported_folder(){
        let folder=Path::new(r"E:\Downloads");
        assert!(supported_source(folder,&[folder.join("报告.pdf")]));
        assert!(!supported_source(folder,&[PathBuf::from(r"E:\Other\报告.pdf")]));
        assert!(!supported_source(Path::new("::{374DE290-123F-4565-9164-39C4925E467B}"),&[]));
        assert!(supported_source(Path::new("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),&[]));
    }
    #[test]fn cold_recycle_bin_uses_a_shell_location() {
        let args=launch_arguments(Path::new(r"C:\profile\explorer-session.json"),Path::new("::{645FF040-5081-101B-9F08-00AA002F954E}"), &[], false).unwrap();
        assert!(!args.iter().any(|arg|arg=="--new-window"));
        assert_eq!(args.last().unwrap(),"shell:RecycleBinFolder");
    }
    #[test]fn destination_verification_leaves_time_for_close_within_the_same_lease(){
        assert_eq!(verification_budget(8000,6500),Some(350));
        assert_eq!(verification_budget(8000,7800),Some(80));
        assert_eq!(verification_budget(8000,7880),None);
        assert_eq!(verification_budget(8000,8100),None);
    }
    #[test]fn temporary_forwarding_is_opt_in_and_ends_with_the_last_window(){
        assert!(!forwarding_policy(false,true,true,false));
        assert!(forwarding_policy(false,true,false,true));
        assert!(!forwarding_policy(false,false,true,true));
        assert!(forwarding_policy(true,false,true,false));
        assert!(!forwarding_policy(true,true,false,true));
    }
    #[test]fn control_panel_and_network_connections_never_authorize_hiding(){
        for value in ["::{26EE0668-A00A-44D7-9371-BEB064C98683}", "::{7007ACC7-3202-11D1-AAD2-00805FC1270E}", "shell:ControlPanelFolder"] {
            assert!(!supported_source(Path::new(value), &[]));
        }
        assert!(supported_source(Path::new(r"C:\temp"), &[]));
    }
    #[test]fn late_selection_wait_is_bounded_and_does_not_renew_the_visibility_lease(){
        assert!(!can_deliver(100,1899,false));assert!(can_deliver(100,1900,false));
        assert!(can_deliver(100,100,true));
        assert!(!close_due(900,549,100,100,true));assert!(close_due(900,550,100,100,true));
        assert!(can_deliver(100,1900,false));
        assert!(!close_due(8000,1900,100,100,false),"the already-delivered folder must still accept a late selection");
        assert!(!close_due(8000,6099,100,100,false));
        assert!(close_due(8000,6100,100,100,false));
        assert!(!close_due(8000,6999,3000,3000,false));
        assert!(close_due(8000,7000,3000,3000,false),"a slow folder still has one second left for confirmation");
        assert!(!close_due(8000,4800,100,4000,false),"an interim empty view must settle again");
        assert!(close_due(900,730,100,500,true),"a slow enumeration must not miss a 40 ms closing window");
        assert!(!close_due(900,700,100,600,true),"late selection has not settled");
        assert!(close_due(900,750,100,600,true));
        assert!(!close_due(900,800,100,650,true),"too little time remains for confirmation and close");
        for stamp in [500,650,780,800,900,1000]{
            assert!(!close_due(900,stamp,500,500,false),"slow empty view must restore rather than close");
            assert!(!close_due(900,stamp,500,500,true),"slow selected view must restore rather than close");
        }
        assert!(!close_due(900,900,100,550,true));assert!(!close_due(900,1000,100,550,true));
    }
    #[test]fn provisional_folder_does_not_overtake_late_wechat_file(){
        assert!(display_ready(938,938,false,true,true));
        assert!(!close_due(8000,938,938,938,false));
        assert!(!close_due(8000,2738,938,938,false));
        assert!(display_ready(1401,1401,true,true,true));
        assert!(display_ready(0,1800,false,true,true));
        assert!(display_ready(0,120,false,true,false));
        assert!(!display_ready(0,120,false,false,false));
        assert!(!can_deliver(0,150,false));
        assert!(!can_deliver(0,1400,false));
        assert!(can_deliver(1401,1401,true));
        assert!(!close_due(8000,1500,1401,1401,true));
        assert!(close_due(8000,1851,1401,1401,true));
        assert!(!close_due(8000,7950,1401,1401,true));
    }
    #[test]
    fn burst_of_source_windows_starts_one_target_and_shares_only_identical_opens() -> Result<()> {
        let mut dispatch = Dispatch::default();
        let mut starts = 0;
        for t in 10..70 {
            dispatch.start_once(t, t + 8000, || { starts += 1; Ok(()) })?;
        }
        assert_eq!(starts, 1);
        assert_eq!(dispatch.opening_until, 8010);
        let peer = Receiver { window: HWND::default(), pid: 1, thread: 2 };
        assert!(!dispatch.deliver(peer, 70, b"dir", || false));
        assert!(dispatch.deliver(peer, 90, b"dir", || true));
        assert_eq!(dispatch.opening_until, 0);
        for t in 91..590 {
            assert!(dispatch.deliver(peer, t, b"dir", || panic!("replayed open")));
        }
        assert!(!dispatch.deliver(peer, 590, b"dir", || false));
        assert!(dispatch.deliver(peer, 600, b"dir/item", || true));
        assert!(!dispatch.deliver(peer, 601, b"dir", || false));
        assert!(!dispatch.deliver(Receiver { thread: 3, ..peer }, 602, b"dir/item", || false));
        assert!(dispatch.start_once(700, 8000, || anyhow::bail!("fixture failed")).is_err());
        assert_eq!(dispatch.opening_until, 0);
        dispatch.start_once(710, 8000, || Ok(()))?;
        Ok(())
    }
    #[test]
    fn folder_confirmation_precedes_late_selection_observation() {
        assert!(needs_confirmation(false, false, false));
        assert!(!needs_confirmation(true, false, true));
        assert!(!needs_confirmation(false, true, false));
        assert!(needs_confirmation(false, true, true));
        assert!(!close_due(8000, 400, 100, 100, false));
        assert!(close_due(8000, 6100, 100, 100, false));
        assert!(!close_due(8000, 6100, 100, 6070, true));
        assert!(close_due(8000, 6220, 100, 6070, true));
    }
    #[test]fn path_comparison_preserves_unicode_and_normalizes_windows_spelling(){assert!(same_path(Path::new(r"E:\资料\Äbc"),Path::new("e:/资料/äBC/")));assert!(!same_path(Path::new(r"E:\a"),Path::new(r"E:\ab")));}
    #[test]
    #[ignore="Explicitly selected owned Explorer window and test profile required"]
    fn native_forwarding_confirms_navigation_before_closing_source()->Result<()>{
        let hwnd:usize=std::env::var("ZSDESK_FORWARD_TEST_HWND")?.parse()?;
        let profile=PathBuf::from(std::env::var_os("ZSDESK_FORWARD_TEST_PROFILE").context("profile")?);
        let executable=PathBuf::from(std::env::var_os("ZSDESK_FORWARD_TEST_EXE").context("exe")?);
        let output=PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("output")?);
        unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED)}.ok()?;let _apartment=Apartment;
        let shell:IShellWindows=unsafe{CoCreateInstance(&ShellWindows,None,CLSCTX_LOCAL_SERVER)}?;
        let snapshot=windows(&shell)?.into_iter().find(|item|item.window.0 as usize==hwnd).context("test Explorer window")?;
        ensure!(snapshot.folder.starts_with(&output),"test must be inside isolated fixtures");
        let selection=snapshot.selected.clone();forward(&profile,&executable,&snapshot)?;
        let deadline=Instant::now()+Duration::from_secs(3);while unsafe{IsWindow(Some(snapshot.window))}.as_bool(){ensure!(Instant::now()<deadline,"source window remained open");thread::sleep(Duration::from_millis(30));}
        let value=serde_json::json!({"state":"passed","folder":snapshot.folder,"selected":selection,"navigation_confirmed":true,"source_closed":true});
        std::fs::write(output.join("forwarding.current.json"),serde_json::to_vec_pretty(&value)?)?;println!("{value}");Ok(())
    }
}

#[test]fn pin_status_never_invokes_an_inverse_or_quick_access_action(){
    assert_eq!(pin_label("固定到“开始”(&P)",false),Some(false));
    assert_eq!(pin_label("从“开始”屏幕取消固定(&U)",false),Some(true));
    assert_eq!(pin_label("从任务栏取消固定(&K)",true),Some(true));
    assert_eq!(pin_label("Pin to &taskbar",true),Some(false));
    assert_eq!(pin_label("固定到快速访问",false),None);
    assert_eq!(pin_label("固定到任务栏",false),None);
}
