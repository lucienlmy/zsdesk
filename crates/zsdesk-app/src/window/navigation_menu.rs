//! A navigation row launches the same isolated Win11 menu as the file list.
use super::*;
use crate::context_menu_process::{AsyncClient, MenuViewContext, Mode};
use std::{cell::RefCell, collections::HashMap, path::Path};
use windows::Win32::{
    Graphics::Gdi::ClientToScreen,
    UI::{
        Input::KeyboardAndMouse::{
            GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_F10, VK_SHIFT,
        },
        Shell::{DefSubclassProc, INameSpaceTreeControl, RemoveWindowSubclass, SetWindowSubclass},
    },
};
use zsdesk_windows::shell::{
    menu::{ContextMenuOptions, MenuInterceptions, MenuOutcome},
    pidl,
};
#[path = "tree_target.rs"]
mod tree_target;
use tree_target::Target;
#[cfg(test)]
pub(super) fn test_active(owner:HWND)->bool{MENUS.with(|m|m.borrow().contains_key(&(owner.0 as isize)))}
#[cfg(test)]
pub(super) fn probe_item(view:HWND,tree:&INameSpaceTreeControl,pt:POINT)->Option<Vec<u8>> {
    tree_target::resolve(view,tree,Some(pt)).map(|t|t.id)
}
const HOOK: usize = 0x5ac107;
pub(super) const TIMER: usize = 0x5ac108;
struct Pending {
    owner: HWND,
    view: HWND,
    identity: pane_input::Identity,
    foreground: HWND,
    client: AsyncClient,
    pidl: Vec<u8>,
}
thread_local! {
 static PRESSED:RefCell<HashMap<isize,Target>>=RefCell::new(HashMap::new());
 static MENUS:RefCell<HashMap<isize,Pending>>=RefCell::new(HashMap::new());
}
impl WindowState {
    pub(super) fn pin_current_folder(&mut self) {
        let Some(path)=self.current_location().as_path().map(Path::to_owned) else {
            self.show_message(zsdesk_core::i18n::text("请选择一个可用的文件夹").into());return;
        };
        self.change_quick_pin(path,true);
    }
    pub(super) fn change_quick_pin(&mut self,path:PathBuf,pin:bool){
        let Some(identity)=self.identity_for_source(self.browser_source)else{return;};
        let target=self.hwnd.0 as isize;
        let result=std::thread::Builder::new().name("zsdesk-quick-access".into()).spawn(move||{
            let result=crate::quick_access::sta(||crate::quick_access::set(&path,pin));
            let owner=HWND(target as *mut _);
            let text=match result{
                Ok(())=>{
                    post(owner,zsdesk_windows::shell::WM_QUICK_ACCESS_CHANGED,0,0);
                    zsdesk_core::i18n::text(if pin{"已固定到快速访问"}else{"已从快速访问取消固定"}).to_owned()
                }
                Err(error)=>error.to_string(),
            };
            pane_input::post(owner,identity,pane_input::Intent::TransferMessage(text));
        });
        if let Err(error)=result{self.show_message(error.to_string());}
    }
}
const PIN_PREF: &str = "quick-access-custom-order.json";
pub(super) fn custom_order(profile: &Path) -> bool {
    let path = profile.with_file_name(PIN_PREF);
    std::fs::symlink_metadata(&path)
        .is_ok_and(|m| m.is_file() && m.len() <= 32 && !m.file_type().is_symlink())
        && std::fs::read(&path).is_ok_and(|b| b == b"true")
}
pub(super) fn toggle_order(profile: &Path) -> anyhow::Result<()> {
    let path = profile.with_file_name(PIN_PREF);
    crate::storage::write_atomic(
        &path,
        if custom_order(profile) {
            b"false"
        } else {
            b"true"
        },
    )?;
    Ok(())
}
pub(super) fn menu_entry(menu: &mut zsdesk_ui::menus::MenuSpec, enabled: bool) -> bool {
    use zsdesk_ui::menus::{self, MenuItemSpec, UiCommand};
    if let Some(i)=menu.items.iter().position(|slot|matches!(slot,MenuItemSpec::Command{command:UiCommand::Custom{id,..},..} if id=="quick-access-remove")){
  menu.items.insert(i,menus::entry(zsdesk_core::i18n::text("显示图钉并自定义快速访问顺序"),"quick-access-local-order",true,enabled));return true;
 }
    menu.items.iter_mut().any(|slot| match slot {
        MenuItemSpec::Submenu { menu, .. } => menu_entry(menu, enabled),
        _ => false,
    })
}
pub(super) fn attach(owner: HWND, tree: &NamespaceTreeHost, profile: &Path) {
    if custom_order(profile) {
        tree.enable_quick_order(profile);
    }
    if let Some((view, _)) = tree.menu_control() {
        let _ = unsafe { SetWindowSubclass(view, Some(procedure), HOOK, owner.0 as usize) };
    }
}
fn source(
    owner: HWND,
    view: HWND,
) -> Option<(
    INameSpaceTreeControl,
    pane_input::Identity,
    ContextMenuOptions,
)> {
    if !unsafe { IsWindow(Some(owner)) }.as_bool() {
        return None;
    }
    let ptr = unsafe { GetWindowLongPtrW(owner, GWLP_USERDATA) } as *const Slot;
    if ptr.is_null() {
        return None;
    }
    let slot = unsafe { &*ptr }.try_borrow().ok()?;
    let state = slot.as_ref()?;
    if state.destroyed || state.session_ending || !state.session.ui.show_tree {
        return None;
    }
    let settings = crate::context_preferences::current(&state.config_path)
        .unwrap_or_else(|| state.session.ui.context_menu.clone());
    let identity = state.identity_for_source(state.browser_source)?;
    let (tree, control) = state.tree.as_ref()?.menu_control()?;
    if tree != view {
        return None;
    }
    let mut options = crate::context_preferences::native(&settings);
    // A tree item has no file-view selection. Shell must own cut, copy and delete.
    options.quick_first = false;
    options.drawn = options.modern;
    Some((control, identity, options))
}
fn lpoint(lp: LPARAM) -> POINT {
    POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    }
}
unsafe extern "system" fn procedure(
    w: HWND,
    m: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let owner = HWND(data as *mut _);
    let key = w.0 as isize;
    let fallback = || unsafe { DefSubclassProc(w, m, wp, lp) };
    if matches!(m, WM_NCDESTROY | WM_CANCELMODE | WM_CAPTURECHANGED) {
        PRESSED.with(|p| p.borrow_mut().remove(&key));
        if m == WM_NCDESTROY {
            cancel(owner);
            let _ = unsafe { RemoveWindowSubclass(w, Some(procedure), id) };
        }
        return fallback();
    }
    if !matches!(
        m,
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_RBUTTONUP | WM_CONTEXTMENU
    ) {
        return fallback();
    }
    let up = m == WM_RBUTTONUP;
    let earlier = if up {
        PRESSED.with(|p| p.borrow_mut().remove(&key))
    } else {
        None
    };
    if up && earlier.is_none() {
        return fallback();
    }
    if up && unsafe { GetCapture() } == w {
        let _ = unsafe { ReleaseCapture() };
    }
    let keyboard = m == WM_CONTEXTMENU && lp.0 == -1;
    if !keyboard && !up && unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 {
        return fallback();
    }
    let Some((control, identity, options)) = source(owner, w) else {
        return if up { LRESULT(0) } else { fallback() };
    };
    let screen = if keyboard {
        None
    } else {
        let mut point = lpoint(lp);
        if m != WM_CONTEXTMENU && !unsafe { ClientToScreen(w, &mut point) }.as_bool() {
            return fallback();
        }
        Some(point)
    };
    let Some(hit) = tree_target::resolve(w, &control, screen) else {
        return if up { LRESULT(0) } else { fallback() };
    };
    if matches!(m, WM_RBUTTONDOWN | WM_RBUTTONDBLCLK) {
        unsafe {
            SetCapture(w);
        }
        if unsafe { GetCapture() } != w {
            return fallback();
        }
        PRESSED.with(|p| p.borrow_mut().insert(key, hit));
        return LRESULT(0);
    }
    if earlier.as_ref().is_some_and(|x| x.node!=hit.node || (x.id!=hit.id &&
        !zsdesk_windows::shell::menu::same_item_identities(std::slice::from_ref(&x.id),std::slice::from_ref(&hit.id)))) {
        return LRESULT(0);
    }
    if let Err(e) = start(owner, w, identity, options, hit, keyboard) {
        pane_input::post(
            owner,
            identity,
            pane_input::Intent::TransferMessage(format!("无法打开导航菜单：{e:#}")),
        );
    }
    LRESULT(0)
}
fn start(
    owner: HWND,
    view: HWND,
    identity: pane_input::Identity,
    options: ContextMenuOptions,
    target: Target,
    keyboard: bool,
) -> anyhow::Result<()> {
    cancel(owner);
    context_menu::close(owner);
    let foreground = unsafe { GetForegroundWindow() };
    let context = MenuViewContext {
        folder: None,
        results: false,
        keyboard,
        f10: keyboard && unsafe { GetKeyState(VK_F10.0 as i32) } < 0,
    };
    let client = AsyncClient::spawn_with_context(
        owner,
        target.point,
        vec![target.id.clone()],
        None,
        options,
        MenuInterceptions {
            rename: false,
            open: true,
            file_actions: false,
        },
        Mode::More,
        false,
        None,
        Some(context),
    )?;
    let s = Pending {
        owner,
        view,
        identity,
        foreground,
        client,
        pidl: target.id,
    };
    anyhow::ensure!(
        unsafe { SetTimer(Some(owner), TIMER, 16, None) } != 0,
        "菜单计时器不可用"
    );
    MENUS.with(|q| q.borrow_mut().insert(owner.0 as isize, s));
    Ok(())
}
pub(super) fn cancel(owner: HWND) {
    let _ = unsafe { KillTimer(Some(owner), TIMER) };
    let old = MENUS.with(|m| m.borrow_mut().remove(&(owner.0 as isize)));
    drop(old);
}
fn valid(owner: HWND, w: HWND, identity: pane_input::Identity) -> bool {
    unsafe { IsWindow(Some(w)) }.as_bool()
        && unsafe { IsChild(owner, w) }.as_bool()
        && pane_input::identity(owner, identity.source) == Some(identity)
}
pub(super) fn poll(owner: HWND) {
    let key = owner.0 as isize;
    let Some(mut s) = MENUS.with(|m| m.borrow_mut().remove(&key)) else {
        return;
    };
    let _ = unsafe { KillTimer(Some(owner), TIMER) };
    if !valid(owner, s.view, s.identity) {
        return;
    }
    let pid = s.client.pid();
    let outcome = s.client.poll(&mut |invoke| {
        let fg = unsafe { GetForegroundWindow() };
        valid(s.owner, s.view, s.identity)
            && (invoke
                || fg == s.owner
                || fg == s.foreground
                || crate::context_menu_process::foreground_is_menu_worker(pid, s.owner))
    });
    if !valid(owner, s.view, s.identity) {
        return;
    }
    let Some(result) = outcome else {
        if unsafe { SetTimer(Some(owner), TIMER, 16, None) } != 0 {
            MENUS.with(|m| {
                m.borrow_mut().entry(key).or_insert(s);
            });
        }
        return;
    };
    let identity = s.identity;
    let feedback = |message: String| {
        pane_input::post(
            owner,
            identity,
            pane_input::Intent::TransferMessage(message),
        );
    };
    let action = match result {
        Ok(v) => v,
        Err(e) => {
            feedback(format!("导航菜单未完成：{e:#}"));
            return;
        }
    };
    match action {
        MenuOutcome::Open
        | MenuOutcome::Explore
        | MenuOutcome::NewTabHere
        | MenuOutcome::NewWindowHere => {
            let Ok(item) = pidl::item_from_pidl(&s.pidl) else {
                return;
            };
            let Some(loc) = (unsafe { zsdesk_windows::shell::location_from_shell_item(&item) })
            else {
                return;
            };
            if !valid(owner, s.view, identity) {
                return;
            }
            let ptr = unsafe { GetWindowLongPtrW(owner, GWLP_USERDATA) } as *const Slot;
            if ptr.is_null() {
                return;
            }
            let Ok(mut slot) = unsafe { &*ptr }.try_borrow_mut() else {
                return;
            };
            let Some(state) = slot.as_mut() else { return };
            if state.picker.is_some() || state.browser_source != identity.source {
                if state.browser_source == identity.source {
                    unsafe {
                        state.navigate_to(loc);
                    }
                }
                return;
            }
            match action {
                MenuOutcome::NewWindowHere => {
                    state.open_in_new_window(&loc);
                }
                MenuOutcome::NewTabHere => unsafe { state.new_tab(loc) },
                _ => unsafe { state.open_folder(loc, FolderSource::Tree) },
            }
        }
        MenuOutcome::PinInExplorer | MenuOutcome::PinTaskbar => {
            let result = crate::explorer_forwarder::pin_target(
                &[s.pidl],
                action == MenuOutcome::PinTaskbar,
                move |result| {
                    pane_input::post(
                        HWND(key as *mut _),
                        identity,
                        pane_input::Intent::TransferMessage(
                            result.unwrap_or_else(|e| e.to_string()),
                        ),
                    );
                },
            );
            if let Err(e) = result {
                feedback(e.to_string());
            }
        }
        MenuOutcome::QuickAccessChanged => {
            post(owner, zsdesk_windows::shell::WM_QUICK_ACCESS_CHANGED, 0, 0)
        }
        _ => {}
    }
}
