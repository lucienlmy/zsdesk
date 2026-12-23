//! Profile-local Quick access ordering. Never unpin/re-pin folders or touch Jump Lists.
use super::*;
use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
};
use windows::{
    core::BSTR,
    Win32::{
        Foundation::POINT,
        Graphics::Gdi::*,
        System::{
            Com::{CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED},
            Variant::VARIANT,
        },
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{
                GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_DOWN,
                VK_ESCAPE, VK_UP,
            },
            Shell::{FolderItem2, IShellDispatch, Shell},
            WindowsAndMessaging::*,
        },
    },
};
const TIMER: usize = 0x50494e;
#[derive(Default)]
pub(super) struct Pins {
    profile: RefCell<Option<PathBuf>>,
    loading: RefCell<Option<mpsc::Receiver<Vec<(String, String)>>>>,
    records: RefCell<Vec<(String, String)>>,
    rows: RefCell<Vec<Row>>,
    drag: Cell<isize>,
    attempts: Cell<u8>,
}
#[derive(Clone, PartialEq, Eq)]
struct Row {
    node: isize,
    param: isize,
    key: Option<String>,
}
fn pinned() -> Result<Vec<(String, String)>> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _apt = Apartment;
    let shell: IShellDispatch = unsafe { CoCreateInstance(&Shell, None, CLSCTX_ALL) }?;
    let folder = unsafe { shell.NameSpace(&VARIANT::from(BSTR::from(QUICK_ACCESS))) }?;
    let items = unsafe { folder.Items() }?;
    let mut out = vec![];
    let mut duplicates = HashSet::new();
    let mut seen = HashSet::new();
    let prop = BSTR::from("System.Home.IsPinned");
    for i in 0..unsafe { items.Count()? }.clamp(0, 512) {
        let Ok(item) =
            unsafe { items.Item(&VARIANT::from(i)) }.and_then(|v| v.cast::<FolderItem2>())
        else {
            continue;
        };
        if !unsafe { item.IsFolder() }.is_ok_and(|v| v.as_bool()) {
            continue;
        }
        let Ok(name) = unsafe { item.Name() }.map(|v| v.to_string().to_lowercase()) else {
            continue;
        };
        if !seen.insert(name.clone()) {
            duplicates.insert(name);
            continue;
        }
        if !unsafe { item.ExtendedProperty(&prop) }
            .ok()
            .and_then(|v| bool::try_from(&v).ok())
            .unwrap_or(false)
        {
            continue;
        }
        if let Ok(path) = unsafe { item.Path() } {
            let key = path.to_string().to_lowercase();
            if !key.is_empty() {
                out.push((name, key));
            }
        }
    }
    out.retain(|(label, _)| !duplicates.contains(label));
    Ok(out)
}
fn get(window: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(window, msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0
}
fn next(w: HWND, how: u32, h: isize) -> isize {
    get(w, TVM_GETNEXTITEM, how as usize, h)
}
fn rect(w: HWND, h: isize) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        std::ptr::write_unaligned((&mut r as *mut RECT).cast::<isize>(), h);
    }
    (get(w, TVM_GETITEMRECT, 0, &mut r as *mut _ as isize) != 0).then_some(r)
}
fn read_rows(w: HWND, records: &[(String, String)]) -> Option<(isize, Vec<Row>)> {
    let root = next(w, TVGN_ROOT, 0);
    if root == 0 {
        return None;
    }
    let mut node = next(w, TVGN_CHILD, root);
    let mut rows = Vec::new();
    let mut params = HashSet::new();
    while node != 0 {
        if rows.len() >= 512 {
            return None;
        }
        let mut buf = [0u16; 520];
        let mut info = TVITEMW {
            mask: TVIF_TEXT | TVIF_PARAM,
            hItem: HTREEITEM(node),
            pszText: PWSTR(buf.as_mut_ptr()),
            cchTextMax: buf.len() as i32,
            ..Default::default()
        };
        if get(w, TVM_GETITEMW, 0, &mut info as *mut _ as isize) == 0
            || !params.insert(info.lParam.0)
        {
            return None;
        }
        let label =
            String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
                .to_lowercase();
        let key = records
            .iter()
            .find(|(x, _)| *x == label)
            .map(|(_, id)| id.clone());
        rows.push(Row {
            node,
            param: info.lParam.0,
            key,
        });
        node = next(w, TVGN_NEXT, node);
    }
    let mut seen = HashSet::new();
    let ambiguous = rows
        .iter()
        .filter_map(|r| r.key.clone())
        .filter(|k| !seen.insert(k.clone()))
        .collect::<HashSet<_>>();
    for r in &mut rows {
        if r.key.as_ref().is_some_and(|k| ambiguous.contains(k)) {
            r.key = None;
        }
    }
    Some((root, rows))
}
fn order(rows: &mut [Row], saved: &[String]) {
    let mut pins = rows
        .iter()
        .filter(|r| r.key.is_some())
        .cloned()
        .collect::<Vec<_>>();
    pins.sort_by_key(|r| {
        saved
            .iter()
            .position(|k| Some(k) == r.key.as_ref())
            .unwrap_or(usize::MAX)
    });
    for (r, pin) in rows.iter_mut().filter(|r| r.key.is_some()).zip(pins) {
        *r = pin;
    }
}
fn reorder(keys: &mut Vec<String>, from: usize, at: usize, after: bool) -> bool {
    if from == at || from >= keys.len() || at >= keys.len() {
        return false;
    }
    let index = at + usize::from(after) - usize::from(from < at);
    if from == index {
        return false;
    }
    let item = keys.remove(from);
    keys.insert(index, item);
    true
}
fn save(path: &Path, order: &[String]) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    f.write_all(&serde_json::to_vec(order)?)?;
    f.persist(path).map_err(|e| e.error)?;
    Ok(())
}
unsafe extern "system" fn compare(a: LPARAM, b: LPARAM, data: LPARAM) -> i32 {
    let ranks = unsafe { &*(data.0 as *const HashMap<isize, usize>) };
    ranks.get(&a.0).cmp(&ranks.get(&b.0)) as i32
}
fn sorted(w: HWND, root: isize, rows: &[Row]) -> bool {
    let ranks: HashMap<isize, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.param, i))
        .collect();
    let cmp = TVSORTCB {
        hParent: HTREEITEM(root),
        lpfnCompare: Some(compare),
        lParam: LPARAM(&ranks as *const _ as isize),
    };
    get(w, TVM_SORTCHILDRENCB, 0, &cmp as *const _ as isize) != 0
}
impl Pins {
    pub(super) fn attach(&self, w: HWND, path: PathBuf) {
        if w.is_invalid() {
            return;
        }
        *self.profile.borrow_mut() = Some(path);
        self.refresh(w);
    }
    pub(super) fn refresh(&self, w: HWND) {
        if self.profile.borrow().is_none() || w.is_invalid() {
            return;
        }
        self.cancel(w);
        self.rows.borrow_mut().clear();
        let (tx, rx) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("zsdesk-quick-pins".into())
            .spawn(move || {
                let _ = tx.send(pinned().unwrap_or_default());
            })
            .is_ok()
        {
            *self.loading.borrow_mut() = Some(rx);
            self.schedule(w);
        }
    }
    fn schedule(&self, w: HWND) {
        self.attempts.set(0);
        unsafe {
            SetTimer(Some(w), TIMER, 140, None);
        }
    }
    fn tick(&self, w: HWND) {
        let _ = unsafe { KillTimer(Some(w), TIMER) };
        let left = self.attempts.get();
        self.attempts.set(left.saturating_add(1));
        let retry = || {
            if left < 28 {
                unsafe {
                    SetTimer(Some(w), TIMER, 150, None);
                }
            }
        };
        if self.drag.get() != 0 {
            return retry();
        }
        let answer = self.loading.borrow().as_ref().map(|rx| rx.try_recv());
        match answer {
            Some(Ok(records)) => {
                self.loading.borrow_mut().take();
                *self.records.borrow_mut() = records;
            }
            Some(Err(mpsc::TryRecvError::Empty)) => return retry(),
            Some(Err(_)) => {
                self.loading.borrow_mut().take();
                return;
            }
            None => {}
        }
        let records = self.records.borrow().clone();
        if records.is_empty() {
            return;
        }
        let Some((root, mut rows)) = read_rows(w, &records) else {
            return retry();
        };
        let Some(path) = self.profile.borrow().clone() else {
            return;
        };
        let saved = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= 128 * 1024)
            .and_then(|_| std::fs::read(path).ok())
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
            .unwrap_or_default();
        let before = rows.iter().map(|x| x.node).collect::<Vec<_>>();
        order(&mut rows, &saved);
        if before.iter().copied().ne(rows.iter().map(|x| x.node)) {
            sorted(w, root, &rows);
        }
        let pins: Vec<_> = rows.into_iter().filter(|r| r.key.is_some()).collect();
        if pins.len() < records.len() && left < 5 {
            retry();
        }
        if *self.rows.borrow()!=pins {
            *self.rows.borrow_mut()=pins;
            let _ = unsafe { InvalidateRect(Some(w), None, false) };
        }
    }
    fn move_to(&self, w: HWND, from: isize, to: isize, after: bool) {
        let Some(path) = self.profile.borrow().clone() else {
            return;
        };
        let records = self.records.borrow().clone();
        let Some((root, mut rows)) = read_rows(w, &records) else {
            return;
        };
        let actual: Vec<_> = rows.iter().filter(|r| r.key.is_some()).cloned().collect();
        let valid = |node| {
            actual.iter().position(|r| {
                r.node == node
                    && self
                        .rows
                        .borrow()
                        .iter()
                        .any(|old| old.node == node && old.key == r.key)
            })
        };
        let (Some(a), Some(b)) = (valid(from), valid(to)) else {
            return;
        };
        let mut keys: Vec<_> = actual.iter().filter_map(|r| r.key.clone()).collect();
        if !reorder(&mut keys, a, b, after) {
            return;
        }
        order(&mut rows, &keys);
        if sorted(w, root, &rows) {
            *self.rows.borrow_mut() = rows.into_iter().filter(|r| r.key.is_some()).collect();
            if save(&path, &keys).is_err() {
                self.schedule(w);
            }
            let _ = unsafe { InvalidateRect(Some(w), None, false) };
        }
    }
    fn cancel(&self, w: HWND) {
        if self.drag.replace(0) != 0 {
            get(w, TVM_SETINSERTMARK, 0, 0);
            if unsafe { GetCapture() } == w {
                let _ = unsafe { ReleaseCapture() };
            }
        }
    }
    fn hit(&self, w: HWND, lp: LPARAM) -> Option<(isize, bool)> {
        let x = lp.0 as i16 as i32;
        let y = (lp.0 >> 16) as i16 as i32;
        let mut client = RECT::default();
        unsafe { GetClientRect(w, &mut client) }.ok()?;
        if x < 0 || x >= client.right || y < 0 || y >= client.bottom {
            return None;
        }
        if self.drag.get() == 0 && x < client.right - scale(26, unsafe { GetDpiForWindow(w) }) {
            return None;
        }
        let rows = self.rows.borrow().clone();
        rows.iter().find_map(|row| {
            rect(w, row.node)
                .filter(|r| y >= r.top && y < r.bottom)
                .map(|r| (row.node, y >= (r.top + r.bottom) / 2))
        })
    }
    fn draw(&self, w: HWND, dc: HDC) {
        let rows = self.rows.borrow().clone();
        if rows.is_empty() {
            return;
        }
        let mut client = RECT::default();
        if unsafe { GetClientRect(w, &mut client) }.is_err() {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(w) };
        let s = |x| scale(x, dpi);
        unsafe {
            let prev = SaveDC(dc);
            let pen = CreatePen(
                PS_SOLID,
                s(2),
                if GetSysColor(COLOR_WINDOW) & 0xff < 128 {
                    COLORREF(0xd4b18b)
                } else {
                    COLORREF(0xb77d40)
                },
            );
            if !pen.is_invalid() {
                SelectObject(dc, pen.into());
                for row in rows {
                    let Some(r) = rect(w, row.node) else {
                        continue;
                    };
                    if r.bottom < 0 || r.top >= client.bottom {
                        continue;
                    }
                    let x = client.right - s(15);
                    let y = (r.top + r.bottom) / 2;
                    let pts = [
                        POINT {
                            x: x - s(3),
                            y: y - s(5),
                        },
                        POINT {
                            x: x + s(3),
                            y: y - s(5),
                        },
                        POINT { x: x + s(2), y },
                        POINT {
                            x: x + s(4),
                            y: y + s(2),
                        },
                        POINT {
                            x: x - s(4),
                            y: y + s(2),
                        },
                        POINT { x: x - s(2), y },
                        POINT {
                            x: x - s(3),
                            y: y - s(5),
                        },
                    ];
                    let _ = Polyline(dc, &pts);
                    let _ = MoveToEx(dc, x, y + s(2), None);
                    let _ = LineTo(dc, x, y + s(7));
                }
                let _ = RestoreDC(dc, prev);
                let _ = DeleteObject(pen.into());
            } else {
                let _ = RestoreDC(dc, prev);
            }
        }
    }
    pub(super) fn message(&self, w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.profile.borrow().is_none() {
            return None;
        }
        match msg {
            WM_TIMER if wp.0 == TIMER => {
                self.tick(w);
                return Some(LRESULT(0));
            }
            TVM_INSERTITEMW | TVM_DELETEITEM => self.schedule(w),
            WM_NCDESTROY => {
                self.cancel(w);
                let _ = unsafe { KillTimer(Some(w), TIMER) };
            }
            WM_PAINT | WM_PRINTCLIENT => {
                let value = unsafe { DefSubclassProc(w, msg, wp, lp) };
                if !self.rows.borrow().is_empty() {
                    let dc = if msg == WM_PAINT {
                        unsafe { GetDC(Some(w)) }
                    } else {
                        HDC(wp.0 as *mut _)
                    };
                    if !dc.is_invalid() {
                        self.draw(w, dc);
                        if msg == WM_PAINT {
                            unsafe {
                                ReleaseDC(Some(w), dc);
                            }
                        }
                    }
                }
                return Some(value);
            }
            WM_LBUTTONDOWN if self.drag.get() == 0 => {
                if let Some((node, _)) = self.hit(w, lp) {
                    unsafe {
                        SetCapture(w);
                    }
                    if unsafe { GetCapture() } == w {
                        self.drag.set(node);
                    }
                    return Some(LRESULT(0));
                }
            }
            WM_MOUSEMOVE if self.drag.get() != 0 => {
                let (to, after) = self.hit(w, lp).unwrap_or((0, false));
                get(w, TVM_SETINSERTMARK, after as usize, to);
                return Some(LRESULT(0));
            }
            WM_LBUTTONUP if self.drag.get() != 0 => {
                let from = self.drag.get();
                let dest = self.hit(w, lp);
                self.cancel(w);
                if let Some((to, after)) = dest {
                    self.move_to(w, from, to, after);
                }
                return Some(LRESULT(0));
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => self.cancel(w),
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize && self.drag.get() != 0 => {
                self.cancel(w);
                return Some(LRESULT(0));
            }
            WM_KEYDOWN
                if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0
                    && (wp.0 == VK_UP.0 as usize || wp.0 == VK_DOWN.0 as usize) =>
            {
                let node = next(w, TVGN_CARET, 0);
                let down = wp.0 == VK_DOWN.0 as usize;
                let pins = self.rows.borrow().clone();
                if let Some(index) = pins.iter().position(|r| r.node == node) {
                    if let Some(other) = index
                        .checked_add_signed(if down { 1 } else { -1 })
                        .and_then(|i| pins.get(i))
                    {
                        self.move_to(w, node, other.node, down);
                    }
                    return Some(LRESULT(0));
                }
            }
            _ => {}
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_rows_keep_frequent_entries_in_place() {
        let mut rows = vec![
            Row {
                node: 1,
                param: 1,
                key: Some("a".into()),
            },
            Row {
                node: 2,
                param: 2,
                key: None,
            },
            Row {
                node: 3,
                param: 3,
                key: Some("b".into()),
            },
        ];
        order(&mut rows, &["b".into(), "a".into()]);
        assert_eq!(rows.iter().map(|r| r.node).collect::<Vec<_>>(), [3, 2, 1]);
        let mut keys = vec!["a".into(), "b".into(), "c".into()];
        assert!(reorder(&mut keys, 0, 2, true));
        assert_eq!(keys, ["b", "c", "a"]);
        assert!(reorder(&mut keys, 2, 0, false));
        assert_eq!(keys, ["a", "b", "c"]);
    }
    #[test]
    #[ignore = "Read only Quick access metadata. No paths or labels are logged."]
    fn native_pin_property_count() {
        println!("confirmed pins={}", pinned().unwrap().len());
    }
}

#[cfg(test)]
#[test]
#[ignore = "Read-only Shell pins, isolated local ordering on hidden namespace control; no changes to Quick access"]
fn native_visible_pin_roles_and_local_order() -> anyhow::Result<()> {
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
    let out =
        PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").unwrap()).join("pin-profile");
    std::fs::create_dir_all(&out)?;
    let win = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            windows::core::w!("STATIC"),
            windows::core::w!("Pins"),
            WS_POPUP,
            -29000,
            -29000,
            370,
            930,
            None,
            None,
            None,
            None,
        )?
    };
    struct Window(HWND);
    impl Drop for Window {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
    let _owned = Window(win);
    let host = unsafe {
        NamespaceTreeHost::create_for_location(
            win,
            RECT {
                left: 0,
                top: 0,
                right: 350,
                bottom: 900,
            },
            &ShellLocation::ThisPc,
        )?
    };
    host.enable_quick_order(&out.join("test-session.json"));
    let view = host.pending_sync.native_tree.get();
    let pins = &host.pending_sync.pins;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !pins.records.borrow().is_empty()
            && pins.rows.borrow().len() == pins.records.borrow().len()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let rows = pins.rows.borrow().clone();
    let expected = pins.records.borrow().len();
    println!("pinned metadata={expected} visible={}", rows.len());
    anyhow::ensure!(
        expected >= 2 && rows.len() == expected,
        "native pinned row count mismatch"
    );
    let before = rows[0].node;
    let moving = rows[1].node;
    pins.move_to(view, moving, before, false);
    let (_, after) = read_rows(view, &pins.records.borrow()).unwrap();
    anyhow::ensure!(
        after.iter().find(|r| r.key.is_some()).map(|r| r.node) == Some(moving),
        "sort was not applied"
    );
    anyhow::ensure!(
        out.join("quick-access-order.json").is_file(),
        "order not saved"
    );
    let current = pinned()?;
    anyhow::ensure!(current == *pins.records.borrow(), "Windows pins changed");
    println!("native sorting OK, profile saved, Windows order unchanged");
    Ok(())
}
