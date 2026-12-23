use super::*;
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
    },
};

const ENABLE: i32 = 301;
const ADDRESS: i32 = 303;
const USER: i32 = 305;
const PASSWORD: i32 = 307;
const INFO: i32 = 309;
const TEST: i32 = 310;
const PUSH: i32 = 311;
const PULL: i32 = 312;
const UNDO: i32 = 313;
const TIMER: usize = 710;
static BUSY: AtomicBool = AtomicBool::new(false);
struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}
struct State {
    profile: PathBuf,
    account: Account,
    task: RefCell<Option<mpsc::Receiver<Result<&'static str>>>>,
    dark: bool,
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn set(h: HWND, id: i32, text: &str) {
    let _ = unsafe { SetDlgItemTextW(h, id, PCWSTR(wide(text).as_ptr())) };
}
fn read(h: HWND, id: i32) -> Result<Vec<u16>> {
    let hwnd = unsafe { GetDlgItem(Some(h), id) }?;
    let length = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    ensure!(length <= 4096, "{}", tr("输入内容过长"));
    let mut value = vec![0u16; length + 1];
    let used = unsafe { GetWindowTextW(hwnd, &mut value) }.max(0) as usize;
    value.truncate(used + 1);
    Ok(value)
}
fn text(h: HWND, id: i32) -> Result<String> {
    let mut v = read(h, id)?;
    v.pop();
    Ok(String::from_utf16(&v)?.trim().to_string())
}
fn ask(h: HWND, msg: &str) -> bool {
    unsafe {
        MessageBoxW(
            Some(h),
            PCWSTR(wide(msg).as_ptr()),
            PCWSTR(wide(tr("WebDAV 同步")).as_ptr()),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}
fn toggle(h: HWND, state: &State) {
    let busy = state.task.borrow().is_some();
    let enabled = unsafe { IsDlgButtonChecked(h, ENABLE) } == BST_CHECKED.0;
    let pending = state.profile.with_file_name(PENDING).is_file();
    for id in [
        1, 2, ENABLE, ADDRESS, USER, PASSWORD, TEST, PUSH, PULL, UNDO,
    ] {
        let active = !busy
            && match id {
                UNDO => pending,
                TEST => enabled,
                PUSH | PULL => enabled && !pending,
                _ => true,
            };
        if let Ok(control) = unsafe { GetDlgItem(Some(h), id) } {
            let _ = unsafe { EnableWindow(control, active) };
        }
    }
}
pub(crate) fn show(owner: HWND, profile: &Path) -> Result<()> {
    ensure!(
        !BUSY.swap(true, Ordering::AcqRel),
        "{}",
        tr("WebDAV 同步窗口已打开")
    );
    let _open = Open;
    let state = State {
        profile: profile.to_owned(),
        account: load_account(profile)?,
        task: RefCell::new(None),
        dark: zsdesk_windows::theme::menus_dark() && !zsdesk_windows::theme::high_contrast(),
    };
    let module = HINSTANCE(unsafe { GetModuleHandleW(None) }?.0);
    let result = unsafe {
        DialogBoxParamW(
            Some(module),
            PCWSTR(300usize as *const u16),
            Some(owner),
            Some(procedure),
            LPARAM(&state as *const _ as isize),
        )
    };
    if result == -1 {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(())
}
fn init(h: HWND, state: &State) {
    let _ = unsafe { SetWindowTextW(h, PCWSTR(wide(tr("WebDAV 同步")).as_ptr())) };
    zsdesk_windows::theme::set_dark_frame(h, state.dark);
    zsdesk_windows::theme::round_corners(h, false);
    crate::utility_panel::themed_actions(
        h,
        state.dark,
        1,
        &[1, 2, TEST, PUSH, PULL, UNDO],
        &[ENABLE],
    );
    for (id, label) in [
        (ENABLE, "启用 WebDAV 同步"),
        (302, "WebDAV 文件夹地址（HTTPS）"),
        (304, "用户名"),
        (306, "应用密码（不保存）"),
        (
            308,
            "手动同步收藏、分类、界面设置和桌面格子布局。仅传输配置与路径，不上传文件内容。",
        ),
        (TEST, "测试连接"),
        (PUSH, "上传本机配置"),
        (PULL, "从云端恢复"),
        (UNDO, "取消待恢复"),
        (1, "保存设置"),
        (2, "关闭"),
    ] {
        set(h, id, tr(label));
    }
    for id in [ADDRESS, USER, PASSWORD] {
        if let Ok(control) = unsafe { GetDlgItem(Some(h), id) } {
            zsdesk_windows::theme::theme_control(control, state.dark);
            unsafe {
                SendMessageW(control, EM_SETLIMITTEXT, Some(WPARAM(4096)), None);
            }
        }
    }
    set(h, ADDRESS, &state.account.folder);
    set(h, USER, &state.account.user);
    let _ = unsafe {
        CheckDlgButton(
            h,
            ENABLE,
            if state.account.enabled {
                BST_CHECKED
            } else {
                BST_UNCHECKED
            },
        )
    };
    if state.profile.with_file_name(PENDING).is_file() {
        set(h, INFO, tr("已有待应用的配置，请先完全退出并重新启动"));
    } else if let Ok(status) = fs::read_to_string(state.profile.with_file_name(STATUS)) {
        set(h, INFO, &status);
    } else {
        set(
            h,
            INFO,
            tr("请填写已创建的文件夹。云端文件名为 ZSDesk-sync.json。"),
        );
    }
    toggle(h, state);
}
fn command(h: HWND, s: &State, id: i32) -> Result<()> {
    if s.task.borrow().is_some() {
        return Ok(());
    }
    if id == ENABLE {
        toggle(h, s);
        return Ok(());
    }
    if id == 2 {
        let _ = unsafe { EndDialog(h, 0) };
        return Ok(());
    }
    if id == UNDO {
        if ask(h, tr("取消尚未应用的恢复操作？本机和云端配置均不会变化。"))
        {
            fs::remove_file(s.profile.with_file_name(PENDING))?;
            set(h, INFO, tr("已取消恢复"));
            toggle(h, s);
        }
        return Ok(());
    }
    let account = Account {
        folder: text(h, ADDRESS)?,
        user: text(h, USER)?,
        enabled: unsafe { IsDlgButtonChecked(h, ENABLE) } == BST_CHECKED.0,
    };
    if id == 1 {
        store_account(&s.profile, &account)?;
        set(h, INFO, tr("设置已保存，应用密码不会写入磁盘"));
        return Ok(());
    }
    let client = dav::Client::new(&account, dav::Password(read(h, PASSWORD)?))?;
    if id==PUSH && !ask(h,tr("将本机收藏、分类、设置和桌面格子布局上传到此地址，并替换现有云端配置？配置包含文件路径。")){return Ok(());}
    if id==PULL && !ask(h,tr("使用此服务器的配置替换本机收藏、分类、设置和桌面格子布局？下次完全退出并启动时生效，原配置会自动备份。只恢复可信来源的配置。")){return Ok(());}
    store_account(&s.profile, &account)?;
    let profile = s.profile.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    ensure!(
        unsafe { SetTimer(Some(h), TIMER, 100, None) } != 0,
        "{}",
        tr("无法启动同步任务")
    );
    if let Err(error) = std::thread::Builder::new()
        .name("zsdesk-webdav".into())
        .spawn(move || {
            let result = match id {
                TEST => client.test().map(|_| "连接成功"),
                PUSH => super::upload(&profile, &client),
                _ => super::download(&profile, &client),
            };
            let _ = tx.send(result);
        })
    {
        let _ = unsafe { KillTimer(Some(h), TIMER) };
        return Err(error.into());
    }
    *s.task.borrow_mut() = Some(rx);
    set(h, INFO, tr("正在连接 WebDAV…"));
    toggle(h, s);
    Ok(())
}
fn finish(h: HWND, s: &State) {
    let result = match s.task.borrow().as_ref().map(|rx| rx.try_recv()) {
        Some(Ok(value)) => value,
        Some(Err(mpsc::TryRecvError::Disconnected)) => {
            Err(anyhow::anyhow!("{}", tr("同步任务已中断")))
        }
        _ => return,
    };
    let _ = unsafe { KillTimer(Some(h), TIMER) };
    s.task.borrow_mut().take();
    let status = match result {
        Ok(label) => tr(label).to_owned(),
        Err(e) => e.to_string(),
    };
    set(h, INFO, &status);
    toggle(h, s);
}
unsafe extern "system" fn procedure(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        unsafe {
            SetWindowLongPtrW(h, GWLP_USERDATA, lp.0);
        }
        init(h, unsafe { &*(lp.0 as *const State) });
        return 1;
    }
    let ptr = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *const State;
    if ptr.is_null() {
        return 0;
    }
    let state = unsafe { &*ptr };
    match msg {
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as i32;
            if !matches!(id, 1 | 2 | ENABLE | TEST | PUSH | PULL | UNDO) {
                return 0;
            }
            if let Err(error) = command(h, state, id) {
                set(h, INFO, &error.to_string());
            }
            1
        }
        WM_CLOSE => {
            let _ = command(h, state, 2);
            1
        }
        WM_TIMER if wp.0 == TIMER => {
            finish(h, state);
            1
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            }
            0
        }
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN if state.dark => {
            let dc = HDC(wp.0 as *mut _);
            let bg = if msg == WM_CTLCOLOREDIT {
                0x383838
            } else {
                0x202020
            };
            unsafe {
                SetTextColor(dc, COLORREF(0xf3f3f3));
                SetBkColor(dc, COLORREF(bg));
                SetDCBrushColor(dc, COLORREF(bg));
                GetStockObject(DC_BRUSH).0 as isize
            }
        }
        _ => 0,
    }
}
