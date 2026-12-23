//! Resolve a Shell identity from the tree that received the input. No file-pane selection.
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    UI::{
        Controls::{TVHITTESTINFO, TVM_GETITEMRECT, TVM_HITTEST},
        Shell::{INameSpaceTreeControl, IShellItem, NSTCGNI_NEXTVISIBLE},
        WindowsAndMessaging::{GetClientRect, SendMessageW},
    },
};
use zsdesk_windows::shell::pidl;
#[derive(Clone)]
pub(super) struct Target {
    pub id: Vec<u8>,
    pub point: POINT,
    pub node: isize,
}
pub(super) fn resolve(
    view: HWND,
    tree: &INameSpaceTreeControl,
    screen: Option<POINT>,
) -> Option<Target> {
    unsafe {
        let mut client = RECT::default();
        GetClientRect(view, &mut client).ok()?;
        let Some(screen) = screen else {
            let selected = tree.GetSelectedItems().ok()?;
            if selected.GetCount().ok()? != 1 {
                return None;
            }
            let item = selected.GetItemAt(0).ok()?;
            let rc = tree.GetItemRect(&item).ok()?;
            if rc.bottom <= rc.top {
                return None;
            }
            let mut p = POINT {
                x: rc.left + 4,
                y: (rc.top + rc.bottom) / 2,
            };
            let mut origin = POINT::default();
            if !ClientToScreen(view, &mut origin).as_bool() {
                return None;
            }
            p.x =
                p.x.clamp(origin.x + 1, origin.x + (client.right - 2).max(1));
            if p.y < origin.y || p.y >= origin.y + client.bottom {
                return None;
            }
            return Some(Target {
                id: pidl::item_pidl(&item)?,
                point: p,
                node:0,
            });
        };
        let mut pt = screen;
        if !ScreenToClient(view, &mut pt).as_bool()
            || pt.x < 0
            || pt.y < 0
            || pt.x >= client.right
            || pt.y >= client.bottom
        {
            return None;
        }
        let mut hit = TVHITTESTINFO {
            pt,
            ..Default::default()
        };
        let node = SendMessageW(
            view,
            TVM_HITTEST,
            None,
            Some(LPARAM(&mut hit as *mut _ as isize)),
        )
        .0;
        if node == 0 {
            return None;
        }
        let mut label = RECT::default();
        std::ptr::write_unaligned((&mut label as *mut RECT).cast::<isize>(), node);
        if SendMessageW(
            view,
            TVM_GETITEMRECT,
            Some(WPARAM(1)),
            Some(LPARAM(&mut label as *mut _ as isize)),
        )
        .0 == 0
            || pt.y < label.top
            || pt.y >= label.bottom
        {
            return None;
        }
        // HitTest implementations use different origins on different shells.
        // Require the returned item's screen rectangle to overlap the actual row.
        let matches = |item: &IShellItem| {
            tree.GetItemRect(item)
                .ok()
                .is_some_and(|r| r.top <= screen.y && screen.y < r.bottom)
        };
        let text = POINT {
            x: label.left + 3,
            y: (label.top + label.bottom) / 2,
        };
        let mut abs = text;
        let _ = ClientToScreen(view, &mut abs);
        for probe in [abs, text, screen, pt] {
            if let Ok(item) = tree.HitTest(&probe) {
                if matches(&item) {
                    return Some(Target {
                        id: pidl::item_pidl(&item)?,
                        point: screen,
                        node,
                    });
                }
            }
        }
        // Some versions only hit-test the text, even in full-row mode.
        let mut item = tree
            .GetRootItems()
            .and_then(|roots| roots.GetItemAt(0))
            .ok()?;
        for _ in 0..192 {
            if matches(&item) {
                return Some(Target {
                    id: pidl::item_pidl(&item)?,
                    point: screen,
                    node,
                });
            }
            item = tree.GetNextItem(&item, NSTCGNI_NEXTVISIBLE).ok()?;
        }
        None
    }
}
