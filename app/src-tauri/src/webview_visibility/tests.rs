//! 実物の HWND と、模擬の表示先。WebView もアプリの準備も使わない。
//! ウィンドウは画面の外に、アクティブにせず作る。
use super::*;
use std::cell::{Cell, RefCell};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

struct Fake {
    visible: Cell<bool>,
    readable: Cell<bool>,
    refuses_to_hide: Cell<bool>,
    requests: RefCell<Vec<bool>>,
}
impl View for Fake {
    fn visible(&self) -> Option<bool> {
        self.readable.get().then(|| self.visible.get())
    }
    fn set_visible(&self, visible: bool) -> Result<(), String> {
        self.requests.borrow_mut().push(visible);
        if !visible && self.refuses_to_hide.get() {
            return Err("fixture refuses to hide".into());
        }
        self.visible.set(visible);
        Ok(())
    }
}

struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}
impl Window {
    fn show(&self, command: SHOW_WINDOW_CMD) {
        unsafe { ShowWindow(self.0, command) };
    }
}

fn fixture() -> (Window, Rc<Fake>) {
    let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            std::ptr::null(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            -20000,
            -20000,
            300,
            200,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!hwnd.is_null());
    let window = Window(hwnd);
    let view = Rc::new(Fake {
        visible: Cell::new(true),
        readable: Cell::new(true),
        refuses_to_hide: Cell::new(false),
        requests: RefCell::new(Vec::new()),
    });
    unsafe { attach(hwnd, view.clone()) }.unwrap();
    (window, view)
}

fn pump() {
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        unsafe { DispatchMessageW(&message) };
    }
}

#[test]
fn only_a_window_on_screen_wants_a_visible_view() {
    assert!(wanted(true, false));
    assert!(!wanted(true, true));
    assert!(!wanted(false, false));
    assert!(!wanted(false, true));
}

#[test]
fn the_view_follows_the_window_through_hide_minimize_and_restore() {
    let (window, view) = fixture();
    assert!(view.visible.get());
    for (command, expected) in [
        (SW_HIDE, false),
        (SW_SHOWNA, true),
        (SW_SHOWMINNOACTIVE, false),
        (SW_SHOWNOACTIVATE, true),
        (SW_SHOWMINNOACTIVE, false),
        (SW_HIDE, false),
        (SW_SHOWNOACTIVATE, true),
    ] {
        window.show(command);
        assert_eq!(view.visible.get(), expected, "ShowWindow({command})");
    }
    for (flag, expected) in [(SWP_HIDEWINDOW, false), (SWP_SHOWWINDOW, true)] {
        unsafe {
            SetWindowPos(
                window.0,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                flag | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        assert_eq!(view.visible.get(), expected, "SetWindowPos({flag:#x})");
    }
}

#[test]
fn a_show_queued_from_outside_the_window_thread_brings_the_view_back() {
    // 見張りのプロセスは、外から ShowWindowAsync でウィンドウを出す。
    let (window, view) = fixture();
    window.show(SW_HIDE);
    assert!(!view.visible.get());
    let hwnd = window.0 as usize;
    std::thread::spawn(move || unsafe {
        ShowWindowAsync(hwnd as HWND, SW_SHOWNOACTIVATE);
    })
    .join()
    .unwrap();
    pump();
    assert!(view.visible.get());
}

#[test]
fn the_periodic_check_brings_back_a_lost_view_and_never_hides_one() {
    let (window, view) = fixture();
    view.visible.set(false);
    unsafe { recover_window(window.0) };
    assert!(view.visible.get(), "a window on screen must not stay blank");
    window.show(SW_HIDE);
    unsafe { recover_window(window.0) };
    assert!(!view.visible.get(), "a hidden window stays hidden");
    view.visible.set(true);
    unsafe { recover_window(window.0) };
    assert!(view.visible.get());
}

#[test]
fn focus_and_activation_show_the_view_but_activating_a_minimized_window_does_not() {
    let (window, view) = fixture();
    for (message, wparam) in [(WM_SETFOCUS, 0), (WM_ACTIVATE, WA_ACTIVE as usize)] {
        view.visible.set(false);
        unsafe { SendMessageW(window.0, message, wparam, 0) };
        assert!(view.visible.get(), "message {message:#x}");
    }
    window.show(SW_SHOWMINNOACTIVE);
    unsafe { SendMessageW(window.0, WM_ACTIVATE, WA_ACTIVE as usize, 0) };
    assert!(!view.visible.get());
}

#[test]
fn a_view_that_cannot_be_read_or_changed_is_left_visible() {
    let (window, view) = fixture();
    view.readable.set(false);
    window.show(SW_HIDE);
    assert!(!view.requests.borrow().contains(&false));
    assert!(view.visible.get());

    view.readable.set(true);
    view.refuses_to_hide.set(true);
    window.show(SW_SHOWNA);
    view.requests.borrow_mut().clear();
    window.show(SW_HIDE);
    assert_eq!(view.requests.borrow().last(), Some(&true));
    assert!(view.visible.get());
}

#[test]
fn destroying_the_window_releases_the_view() {
    let (window, view) = fixture();
    assert_eq!(Rc::strong_count(&view), 2);
    drop(window);
    assert_eq!(Rc::strong_count(&view), 1);
}
