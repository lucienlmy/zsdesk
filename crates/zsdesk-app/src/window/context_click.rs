//! Some Windows 10 DefView controls consume the first right-click to select a
//! row without sending WM_CONTEXTMENU. Let them keep their native OLE drag and
//! supply a menu only if a stationary click produced no request.
use super::super::{global_search::InputWatch, pane_input::Identity};
use super::*;
use std::time::{Duration, Instant};

pub(in crate::window) const TIMER: usize = 0x5a79;
const MAX_WAIT: Duration = Duration::from_millis(220);

struct Click {
    window: HWND,
    identity: Identity,
    point: POINT,
    generation: Option<u64>,
    input: InputWatch,
    expires: Instant,
    drag: (i32, i32),
    select_on_fallback: bool,
}

fn packed(point: POINT) -> LPARAM {
    LPARAM(((point.x as u16 as u32) | ((point.y as u16 as u32) << 16)) as isize)
}

impl Click {
    fn capture(owner: HWND, window: HWND, identity: Identity, point: POINT) -> Option<Self> {
        let dpi = unsafe { GetDpiForWindow(owner) }.max(96);
        Some(Self {
            window,
            identity,
            point,
            select_on_fallback: false,
            generation: generation(owner),
            input: InputWatch::new()?,
            expires: Instant::now() + MAX_WAIT,
            drag: (
                unsafe { GetSystemMetricsForDpi(SM_CXDRAG, dpi) }.max(1),
                unsafe { GetSystemMetricsForDpi(SM_CYDRAG, dpi) }.max(1),
            ),
        })
    }

    fn stationary(&self, point: POINT) -> bool {
        (point.x - self.point.x).abs() < self.drag.0 && (point.y - self.point.y).abs() < self.drag.1
    }

    fn valid(&self, owner: HWND) -> bool {
        !self.input.changed()
            && generation(owner) == self.generation
            && live_source(owner, self.window, self.identity)
    }
}

#[derive(Default)]
pub(in crate::window) struct RowClick(Option<Click>);

impl RowClick {
    pub(in crate::window) fn observe(&mut self, owner: HWND, message: &MSG, slot: &Slot) -> bool {
        if message.message != WM_RBUTTONDOWN && self.0.is_none() {
            return false;
        }
        self.observe_legacy(
            owner,
            message,
            slot,
            theme::windows10_shell(theme::os_build()),
        )
    }

    pub(in crate::window) fn observe_legacy(
        &mut self,
        owner: HWND,
        message: &MSG,
        slot: &Slot,
        legacy: bool,
    ) -> bool {
        match message.message {
            WM_RBUTTONDOWN => {
                self.0 = None;
                clear(owner);
                if message.wParam.0 != 2 || !legacy || unsafe { GetKeyState(VK_MENU.0 as i32) } < 0 || text_input_window(message.hwnd) {
                    return false;
                }
                let Some((window, identity)) = slot.try_borrow().ok().and_then(|slot| {
                    let state = slot.as_ref()?;
                    let (window, source) = state.file_view_for_input(message.hwnd)?;
                    Some((window, state.identity_for_source(source)?))
                }) else {
                    return false;
                };
                if menu::control_owns_context_menu(window, message.hwnd) {
                    return false;
                }
                // Never select or focus an item on button down. DefView must
                // receive the press with the original drag source intact.
                if menu::classify_view_menu_point(window, message.hwnd, packed(message.pt))
                    != menu::ViewMenuTarget::Selection {
                    return false;
                }
                let Some(mut click) = Click::capture(owner, window, identity, message.pt) else {
                    return false;
                };
                if click.valid(owner) {
                    click.select_on_fallback = true;
                    self.0 = Some(click);
                }
                return true; // skip blank-space gestures, continue native dispatch
            }
            WM_MOUSEMOVE => {
                if self
                    .0
                    .as_ref()
                    .is_some_and(|c| message.wParam.0 & 2 == 0 || !c.stationary(message.pt))
                {
                    self.0 = None;
                }
            }
            WM_RBUTTONUP => {
                if let Some(mut click) = self.0.take() {
                    if click.valid(owner) && click.stationary(message.pt) && message.wParam.0 == 0 {
                        click.expires = Instant::now() + MAX_WAIT;
                        schedule(owner, click);
                    }
                }
            }
            WM_CANCELMODE | WM_KEYDOWN | WM_SYSKEYDOWN | WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
                self.0 = None
            }
            _ => {}
        }
        false
    }
}

thread_local! { static PENDING: RefCell<HashMap<isize, Click>> = RefCell::new(HashMap::new()); }

pub(super) fn clear(owner: HWND) {
    PENDING.with(|pending| {
        pending.borrow_mut().remove(&(owner.0 as isize));
    });
    let _ = unsafe { KillTimer(Some(owner), TIMER) };
}

fn schedule(owner: HWND, click: Click) -> bool {
    if unsafe { SetTimer(Some(owner), TIMER, 24, None) } == 0 {
        return false;
    }
    PENDING.with(|pending| {
        pending.borrow_mut().insert(owner.0 as isize, click);
    });
    true
}

pub(super) fn retry(owner: HWND, window: HWND, identity: Identity, point: POINT) -> bool {
    Click::capture(owner, window, identity, point).is_some_and(|click| schedule(owner, click))
}

pub(in crate::window) fn poll(owner: HWND) {
    poll_for(owner, unsafe { GetForegroundWindow() });
}

pub(in crate::window) fn poll_for(owner: HWND, foreground: HWND) {
    let _ = unsafe { KillTimer(Some(owner), TIMER) };
    let Some(mut click) = PENDING.with(|pending| pending.borrow_mut().remove(&(owner.0 as isize)))
    else {
        return;
    };
    if !click.valid(owner) || foreground != owner || Instant::now() >= click.expires {
        return;
    }
    let Ok(view) = menu::attached_menu_view(click.window) else {
        return;
    };
    if std::mem::take(&mut click.select_on_fallback)
        && !matches!(menu::prepare_pointer_menu(click.window, packed(click.point)),
            Ok((_, menu::ViewMenuTarget::Selection))) {
        return;
    }
    if !menu::selected_view_item_at(click.window, packed(click.point)) {
        if click.valid(owner) && Instant::now() < click.expires {
            schedule(owner, click);
        }
        return;
    }
    if !click.valid(owner) {
        return;
    }
    if let Err(error) = start(
        owner,
        click.window,
        &view,
        click.identity,
        click.point,
        false,
        false,
        false,
        false,
        None,
    ) {
        if error.code() == menu::SELECTION_PENDING
            && click.valid(owner)
            && Instant::now() < click.expires
        {
            schedule(owner, click);
        } else if error.code() != menu::SELECTION_PENDING {
            menu::report_failure(click.window, error.code());
        }
    }
}
