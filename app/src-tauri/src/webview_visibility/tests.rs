//! 実物の HWND と、模擬の表示先。WebView もアプリの準備も使わない。
//! ウィンドウは画面の外に、アクティブにせず作る。
use super::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Request {
    Visible(bool),
    Low(bool),
}
use Request::{Low, Visible};

struct Fake {
    visible: Cell<bool>,
    readable: Cell<bool>,
    refuses_to_hide: Cell<bool>,
    low: Cell<bool>,
    old_runtime: Cell<bool>,
    memory_readable: Cell<bool>,
    refuses_to_lower: Cell<bool>,
    playing: Cell<bool>,
    audio_readable: Cell<bool>,
    requests: RefCell<Vec<Request>>,
    /// 外から出された画面の記録をそろえる処理が呼ばれた回数。
    aligned: Cell<u32>,
}
impl Fake {
    fn asked(&self, request: Request) -> bool {
        self.requests.borrow().contains(&request)
    }
}
impl View for Fake {
    fn visible(&self) -> Option<bool> {
        self.readable.get().then(|| self.visible.get())
    }
    fn set_visible(&self, visible: bool) -> Result<(), String> {
        self.requests.borrow_mut().push(Visible(visible));
        if !visible && self.refuses_to_hide.get() {
            return Err("fixture refuses to hide".into());
        }
        self.visible.set(visible);
        Ok(())
    }
    fn low_memory(&self) -> Result<Option<bool>, String> {
        if !self.memory_readable.get() {
            return Err("fixture cannot read the memory target".into());
        }
        Ok((!self.old_runtime.get()).then(|| self.low.get()))
    }
    fn set_low_memory(&self, low: bool) -> Result<(), String> {
        self.requests.borrow_mut().push(Low(low));
        if low && self.refuses_to_lower.get() {
            return Err("fixture refuses to lower".into());
        }
        self.low.set(low);
        Ok(())
    }
    fn playing_audio(&self) -> Result<bool, String> {
        if !self.audio_readable.get() {
            return Err("fixture cannot read audio".into());
        }
        Ok(self.playing.get())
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
        // テストを並行して実行するなど、ほかでもウィンドウを操作していると、Windows は
        // 位置の通知を送らずに最小化することがある。手続きは今の状態を読むので、送り直す。
        if unsafe { IsIconic(self.0) } != 0 {
            unsafe {
                SetWindowPos(
                    self.0,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }
    }
}

fn fixture() -> (Window, Rc<Fake>) {
    fixture_after(Duration::from_millis(LOW_MEMORY_AFTER_MS.into()))
}

/// `delay` は、隠れてからメモリの目標を下げるまでの時間。
fn fixture_after(delay: Duration) -> (Window, Rc<Fake>) {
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
        low: Cell::new(false),
        old_runtime: Cell::new(false),
        memory_readable: Cell::new(true),
        refuses_to_lower: Cell::new(false),
        playing: Cell::new(false),
        audio_readable: Cell::new(true),
        requests: RefCell::new(Vec::new()),
        aligned: Cell::new(0),
    });
    // 弱い参照にして、ウィンドウが壊れたときに表示先が解放されることを妨げない。
    let counted = Rc::downgrade(&view);
    let align = Rc::new(move || {
        if let Some(view) = counted.upgrade() {
            view.aligned.set(view.aligned.get() + 1);
        }
    });
    unsafe { attach(hwnd, view.clone(), delay.as_millis() as u32, align) }.unwrap();
    (window, view)
}

fn pump() {
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        unsafe { DispatchMessageW(&message) };
    }
}

fn pump_for(duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn pump_until(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        pump();
        std::thread::sleep(Duration::from_millis(5));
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
fn the_record_is_aligned_once_each_time_a_hidden_window_comes_back() {
    let (window, view) = fixture();
    assert_eq!(view.aligned.get(), 0, "attaching is not a comeback");
    // 隠れる、最小化する、動かす、大きさを変える、のどれでも呼ばない。
    for command in [SW_HIDE, SW_SHOWMINNOACTIVE] {
        window.show(command);
        assert_eq!(view.aligned.get(), 0, "ShowWindow({command})");
    }
    for (command, expected) in [
        (SW_SHOWNOACTIVATE, 1),
        (SW_SHOWMINNOACTIVE, 1),
        (SW_RESTORE, 2),
        (SW_HIDE, 2),
        (SW_SHOWNOACTIVATE, 3),
    ] {
        window.show(command);
        assert_eq!(view.aligned.get(), expected, "ShowWindow({command})");
    }
    // 画面にある間の位置や大きさの変更では、呼び直さない。そろえる処理が起こす通知も同じ。
    for (x, width) in [(-19000, 300), (-19000, 320), (-18000, 340)] {
        unsafe {
            SetWindowPos(
                window.0,
                std::ptr::null_mut(),
                x,
                -20000,
                width,
                200,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )
        };
        pump();
    }
    unsafe { reconcile_window(window.0) };
    assert_eq!(
        view.aligned.get(),
        3,
        "moving or resizing is not a comeback"
    );
}

#[test]
fn a_show_queued_from_outside_aligns_the_record_after_the_message_is_handled() {
    let (window, view) = fixture();
    window.show(SW_HIDE);
    let hwnd = window.0 as usize;
    std::thread::spawn(move || unsafe {
        ShowWindowAsync(hwnd as HWND, SW_SHOWNOACTIVATE);
    })
    .join()
    .unwrap();
    assert_eq!(view.aligned.get(), 0);
    pump();
    assert_eq!(view.aligned.get(), 1);
}

#[test]
fn the_periodic_check_matches_the_view_to_the_window_in_both_directions() {
    let (window, view) = fixture();
    view.visible.set(false);
    unsafe { reconcile_window(window.0) };
    assert!(view.visible.get(), "a window on screen must not stay blank");
    window.show(SW_HIDE);
    unsafe { reconcile_window(window.0) };
    assert!(!view.visible.get(), "a hidden window stays hidden");
    view.visible.set(true);
    unsafe { reconcile_window(window.0) };
    assert!(!view.visible.get(), "a hidden window must not stay visible");
}

#[test]
fn a_minimize_without_notification_is_hidden_and_then_lowered_by_the_periodic_check() {
    let (window, view) = fixture_after(SHORT);
    // スタイルを直接変えると、位置の通知なしに最小化された状態になる。
    unsafe {
        let style = GetWindowLongPtrW(window.0, GWL_STYLE);
        SetWindowLongPtrW(window.0, GWL_STYLE, style | WS_MINIMIZE as isize);
    }
    assert_ne!(unsafe { IsIconic(window.0) }, 0);
    assert!(view.visible.get(), "the window procedure heard nothing");
    pump_for(SHORT * 2);
    assert!(!view.asked(Low(true)), "no delay was started");

    unsafe { reconcile_window(window.0) };
    assert!(!view.visible.get());
    pump_until("lowered", || view.low.get());
}

#[test]
fn the_periodic_check_does_not_restart_the_delay() {
    let (window, view) = fixture_after(Duration::from_millis(400));
    window.show(SW_HIDE);
    let started = Instant::now();
    while !view.low.get() {
        assert!(started.elapsed() < Duration::from_secs(5), "never lowered");
        unsafe { reconcile_window(window.0) };
        pump_for(Duration::from_millis(50));
    }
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
    assert!(!view.asked(Visible(false)));
    assert!(view.visible.get());

    view.readable.set(true);
    view.refuses_to_hide.set(true);
    window.show(SW_SHOWNA);
    view.requests.borrow_mut().clear();
    window.show(SW_HIDE);
    assert_eq!(view.requests.borrow().last(), Some(&Visible(true)));
    assert!(view.visible.get());
}

#[test]
fn destroying_the_window_releases_the_view() {
    let (window, view) = fixture();
    assert_eq!(Rc::strong_count(&view), 2);
    drop(window);
    assert_eq!(Rc::strong_count(&view), 1);
}

const SHORT: Duration = Duration::from_millis(200);

#[test]
fn a_window_that_stays_off_screen_is_lowered_after_the_delay() {
    for command in [SW_HIDE, SW_SHOWMINNOACTIVE] {
        let delay = Duration::from_millis(400);
        let (window, view) = fixture_after(delay);
        let started = Instant::now();
        window.show(command);
        pump_until("lowered", || view.low.get());
        // Win32 のタイマーは、時計の刻みの分だけ早く届くことがある。
        assert!(started.elapsed() >= delay - Duration::from_millis(32));
        assert!(!view.visible.get());
    }
}

#[test]
fn messages_to_a_hidden_window_do_not_restart_the_delay() {
    let (window, view) = fixture_after(Duration::from_millis(400));
    window.show(SW_HIDE);
    let started = Instant::now();
    let mut x = -20000;
    while !view.low.get() {
        assert!(started.elapsed() < Duration::from_secs(5), "never lowered");
        x -= 1;
        unsafe {
            SetWindowPos(
                window.0,
                std::ptr::null_mut(),
                x,
                -20000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        pump_for(Duration::from_millis(50));
    }
}

#[test]
fn a_window_shown_again_before_the_delay_is_not_lowered() {
    let (window, view) = fixture_after(Duration::from_secs(1));
    window.show(SW_HIDE);
    pump_for(Duration::from_millis(50));
    window.show(SW_SHOWNA);
    pump_for(Duration::from_millis(1500));
    assert!(!view.asked(Low(true)));
}

#[test]
fn every_way_back_returns_to_normal_before_showing_the_view() {
    let (window, view) = fixture_after(SHORT);
    let lower = || {
        window.show(SW_HIDE);
        pump_until("lowered", || view.low.get());
        view.requests.borrow_mut().clear();
    };
    let expect_restored = |path: &str| {
        assert_eq!(
            view.requests.borrow().as_slice(),
            [Low(false), Visible(true)],
            "{path}"
        );
    };
    lower();
    window.show(SW_SHOWNA);
    expect_restored("show");
    lower();
    unsafe { SendMessageW(window.0, WM_SETFOCUS, 0, 0) };
    expect_restored("focus");

    // 表示に戻るメッセージを取りこぼした形。定期処理が同じ順で戻す。
    window.show(SW_SHOWNA);
    view.visible.set(false);
    view.low.set(true);
    view.requests.borrow_mut().clear();
    unsafe { reconcile_window(window.0) };
    expect_restored("periodic check");

    // 表示のまま目標だけが下がっていても、通常へ戻す。
    view.low.set(true);
    unsafe { reconcile_window(window.0) };
    assert!(!view.low.get());
}

#[test]
fn the_target_stays_normal_while_audio_plays() {
    let (window, view) = fixture_after(SHORT);
    view.playing.set(true);
    window.show(SW_HIDE);
    pump_for(SHORT * 3);
    assert!(!view.asked(Low(true)));
    view.playing.set(false);
    pump_until("lowered after playback", || view.low.get());
    view.playing.set(true);
    pump_until("normal during playback", || !view.low.get());
}

#[test]
fn a_runtime_without_the_memory_target_is_left_alone() {
    let (window, view) = fixture_after(SHORT);
    view.old_runtime.set(true);
    window.show(SW_HIDE);
    pump_for(SHORT * 3);
    window.show(SW_SHOWNA);
    assert_eq!(
        view.requests.borrow().as_slice(),
        [Visible(false), Visible(true)]
    );
}

#[test]
fn a_memory_target_or_audio_state_that_fails_is_left_normal() {
    let (window, view) = fixture_after(SHORT);
    view.refuses_to_lower.set(true);
    window.show(SW_HIDE);
    pump_until("asked to lower", || view.asked(Low(true)));
    assert_eq!(view.requests.borrow().last(), Some(&Low(false)));

    window.show(SW_SHOWNA);
    view.refuses_to_lower.set(false);
    view.memory_readable.set(false);
    view.requests.borrow_mut().clear();
    window.show(SW_HIDE);
    pump_until("asked for normal", || view.asked(Low(false)));
    pump_for(SHORT * 2);
    assert!(!view.asked(Low(true)));

    // 下げた後で再生状態が読めなくなったら、通常へ戻す。
    view.memory_readable.set(true);
    pump_until("lowered", || view.low.get());
    view.audio_readable.set(false);
    pump_until("normal when audio is unknown", || !view.low.get());
}
