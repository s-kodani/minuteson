//! 実物の HWND と WebView2 で、画面が隠れる経路と出る経路を順にたどる。
//! アプリの準備、保存先、録音は使わない。Common Controls の指定は
//! `recorder_panel::native_tests` が同じテストの実行ファイルに付けている。
use super::*;
use crate::recorder_panel::PanelVisibility;
use crate::recording_confirmation::StopDecisionStore;
use crate::session::SessionStore;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetForegroundWindow, GetWindowLongW, IsIconic, IsWindowVisible, IsZoomed,
    PeekMessageW, ShowWindow, ShowWindowAsync, GWL_EXSTYLE, MSG, PM_REMOVE, SW_MINIMIZE,
    SW_RESTORE, WM_TIMER, WS_EX_TOPMOST,
};

const LOW_AFTER_MS: u32 = 1500;

/// `run_iteration` は内部の `WM_PAINT` を処理した時点で戻る。`WM_PAINT` は `WM_TIMER` より
/// 先に取り出されるので、これだけで回すとタイマーが一度も届かない。
fn dispatch_timers() {
    let mut message: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: このスレッドのウィンドウに届くタイマーだけを取り出して配る。
    while unsafe {
        PeekMessageW(
            &mut message,
            std::ptr::null_mut(),
            WM_TIMER,
            WM_TIMER,
            PM_REMOVE,
        )
    } != 0
    {
        unsafe { DispatchMessageW(&message) };
    }
}

#[allow(deprecated)]
fn pump(app: &mut tauri::App, duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        app.run_iteration(|_, _| {});
        dispatch_timers();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for<T>(app: &mut tauri::App, receiver: &mpsc::Receiver<T>) -> T {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(value) = receiver.try_recv() {
            return value;
        }
        assert!(Instant::now() < until, "WebView did not answer");
        pump(app, Duration::from_millis(10));
    }
}

fn view_visible(app: &mut tauri::App, window: &WebviewWindow) -> bool {
    let (sender, receiver) = mpsc::channel();
    window
        .with_webview(move |webview| sender.send(webview.controller().visible()).unwrap())
        .unwrap();
    wait_for(app, &receiver).expect("IsVisible is unreadable")
}

fn view_is_low(app: &mut tauri::App, window: &WebviewWindow) -> bool {
    let (sender, receiver) = mpsc::channel();
    window
        .with_webview(move |webview| sender.send(webview.controller().low_memory()).unwrap())
        .unwrap();
    wait_for(app, &receiver)
        .expect("MemoryUsageTargetLevel is unreadable")
        .expect("this WebView2 runtime has no memory target")
}

/// 目標が下がらなかったときに、どこで止まったかが分かる情報。
fn describe(app: &mut tauri::App, window: &WebviewWindow) -> String {
    let (sender, receiver) = mpsc::channel();
    window
        .with_webview(move |webview| {
            let view = webview.controller();
            sender
                .send(format!(
                    "visible={:?} low={:?} playing={:?}",
                    view.visible(),
                    view.low_memory(),
                    view.playing_audio()
                ))
                .unwrap()
        })
        .unwrap();
    wait_for(app, &receiver)
}

fn page_state(app: &mut tauri::App, window: &WebviewWindow) -> String {
    let (sender, receiver) = mpsc::channel();
    window
        .eval_with_callback("document.visibilityState", move |value| {
            let _ = sender.send(value);
        })
        .unwrap();
    wait_for(app, &receiver)
}

#[track_caller]
fn expect(app: &mut tauri::App, window: &WebviewWindow, visible: bool, path: &str) {
    pump(app, Duration::from_millis(400));
    assert_eq!(view_visible(app, window), visible, "IsVisible after {path}");
    let state = if visible { "\"visible\"" } else { "\"hidden\"" };
    assert_eq!(page_state(app, window), state, "page after {path}");
    // 表示中と、隠れた直後は通常。
    assert!(!view_is_low(app, window), "memory target after {path}");
    eprintln!("{path}: IsVisible={visible}, visibilityState={state}");
}

#[test]
#[ignore = "opens isolated native test windows; run explicitly on a Windows desktop"]
fn every_way_of_hiding_and_showing_the_main_window_reaches_the_webview() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let mut app = tauri::Builder::default()
        .any_thread()
        .manage(PanelVisibility::default())
        .manage(SessionStore::default())
        .manage(StopDecisionStore::default())
        .build(context)
        .unwrap();
    let handle = app.handle().clone();
    let main = WebviewWindowBuilder::new(
        &app,
        "main",
        WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("MON isolated visibility test")
    .data_directory(temp.path().join("webview"))
    .inner_size(400.0, 300.0)
    .build()
    .unwrap();
    pump(&mut app, Duration::from_millis(1000));
    let hwnd = main.hwnd().unwrap().0 as usize;
    // 製品の 60 秒は待てないので、短くして付ける。
    install_after(&handle, LOW_AFTER_MS);
    expect(&mut app, &main, true, "install");

    main.hide().unwrap();
    expect(&mut app, &main, false, "hide");
    crate::residency::restore(&handle).unwrap();
    expect(&mut app, &main, true, "restore from the tray");

    main.minimize().unwrap();
    expect(&mut app, &main, false, "minimize");
    main.unminimize().unwrap();
    expect(&mut app, &main, true, "unminimize");

    unsafe { ShowWindow(hwnd as HWND, SW_MINIMIZE) };
    expect(&mut app, &main, false, "minimize from the taskbar");
    unsafe { ShowWindow(hwnd as HWND, SW_RESTORE) };
    expect(&mut app, &main, true, "restore from the taskbar");

    main.minimize().unwrap();
    expect(&mut app, &main, false, "minimize before the second launch");
    crate::residency::restore(&handle).unwrap();
    expect(&mut app, &main, true, "second launch");

    // 見張りのプロセスが使うのと同じ復帰。
    main.hide().unwrap();
    expect(&mut app, &main, false, "hide before the supervisor");
    let probe = crate::residency::Probe {
        main: hwnd as u64,
        ..Default::default()
    };
    let pid = std::process::id();
    std::thread::spawn(move || crate::residency::windows::restore(pid, &probe))
        .join()
        .unwrap();
    expect(&mut app, &main, true, "supervisor restore");

    // 隠れたままなら目標が下がり、戻すと通常になる。ページのスクリプトは動き続ける。
    // 1 回目は見張りの復帰の直後。外からの表示は tao の記録に残らないので、製品の収納の関数を使う。
    for minimize in [false, true] {
        if minimize {
            main.minimize().unwrap();
        } else {
            crate::residency::hide_main(&main).unwrap();
        }
        pump(&mut app, Duration::from_millis(u64::from(LOW_AFTER_MS) * 3));
        assert!(
            view_is_low(&mut app, &main),
            "not lowered while hidden: {}",
            describe(&mut app, &main)
        );
        assert_eq!(page_state(&mut app, &main), "\"hidden\"");
        crate::residency::restore(&handle).unwrap();
        expect(&mut app, &main, true, "restore from a lowered view");
    }

    // 切り替えを取りこぼした場合の保険。画面にないのに表示のままなら、隠して目標も下げる。
    main.hide().unwrap();
    pump(&mut app, Duration::from_millis(200));
    let (sender, receiver) = mpsc::channel();
    main.with_webview(move |webview| {
        webview.controller().set_visible(true).unwrap();
        sender.send(()).unwrap();
    })
    .unwrap();
    wait_for(&mut app, &receiver);
    assert!(view_visible(&mut app, &main));
    reconcile(&handle);
    expect(&mut app, &main, false, "periodic check of a hidden window");
    pump(&mut app, Duration::from_millis(u64::from(LOW_AFTER_MS) * 3));
    assert!(
        view_is_low(&mut app, &main),
        "not lowered after the check: {}",
        describe(&mut app, &main)
    );
    crate::residency::restore(&handle).unwrap();
    expect(&mut app, &main, true, "restore after the check");

    // 画面にあるのに非表示なら、戻す。
    let (sender, receiver) = mpsc::channel();
    main.with_webview(move |webview| {
        webview.controller().set_low_memory(true).unwrap();
        webview.controller().set_visible(false).unwrap();
        sender.send(()).unwrap();
    })
    .unwrap();
    wait_for(&mut app, &receiver);
    assert!(!view_visible(&mut app, &main));
    reconcile(&handle);
    expect(&mut app, &main, true, "periodic check of a shown window");

    main.hide().unwrap();
    unsafe { ShowWindowAsync(hwnd as HWND, SW_RESTORE) };
    expect(&mut app, &main, true, "queued restore right after hiding");

    main.destroy().unwrap();
    pump(&mut app, Duration::from_millis(200));
    app.cleanup_before_exit();
}

/// 見張りのプロセスと同じ復帰を、別のスレッドから行う。
fn supervisor_restore(hwnd: usize) {
    let probe = crate::residency::Probe {
        main: hwnd as u64,
        ..Default::default()
    };
    let pid = std::process::id();
    std::thread::spawn(move || crate::residency::windows::restore(pid, &probe))
        .join()
        .unwrap();
}

/// 実際のウィンドウの状態。tao の記録ではなく Win32 に尋ねる。
#[derive(Debug, PartialEq)]
struct Real {
    visible: bool,
    iconic: bool,
    zoomed: bool,
    topmost: bool,
}

fn real(hwnd: usize) -> Real {
    let hwnd = hwnd as HWND;
    Real {
        visible: unsafe { IsWindowVisible(hwnd) } != 0,
        iconic: unsafe { IsIconic(hwnd) } != 0,
        zoomed: unsafe { IsZoomed(hwnd) } != 0,
        topmost: unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0,
    }
}

/// 隠れている間に、見張りのプロセスの復帰を挟んでから表示指定を変えても、画面が残る。
/// 外からの表示は tao の記録に残らないので、記録をそろえる処理がないと、tao が記録に合わせて画面を隠す。
#[test]
#[ignore = "opens isolated native test windows; run explicitly on a Windows desktop"]
fn a_window_shown_from_outside_survives_changes_to_its_display_settings() {
    let temp = tempfile::tempdir().unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let mut app = tauri::Builder::default()
        .any_thread()
        .manage(PanelVisibility::default())
        .manage(SessionStore::default())
        .manage(StopDecisionStore::default())
        .build(context)
        .unwrap();
    let handle = app.handle().clone();
    let main = WebviewWindowBuilder::new(
        &app,
        "main",
        WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("MON isolated outside-show test")
    .data_directory(temp.path().join("webview"))
    .inner_size(400.0, 300.0)
    .build()
    .unwrap();
    pump(&mut app, Duration::from_millis(1000));
    install_after(&handle, LOW_AFTER_MS);
    pump(&mut app, Duration::from_millis(300));
    let hwnd = main.hwnd().unwrap().0 as usize;

    // どの経路でも、通常の状態から始める。
    let reset = |app: &mut tauri::App| {
        crate::residency::restore(&handle).unwrap();
        main.set_always_on_top(false).unwrap();
        main.unmaximize().unwrap();
        pump(app, Duration::from_millis(400));
    };
    // 隠すか最小化して、見張りのプロセスと同じ復帰をし、tao の記録がそろうまで待つ。
    // 戻り値は、復帰の直後の実際の状態。
    let restored_from_outside = |app: &mut tauri::App, hide: bool, maximized: bool| {
        if maximized {
            main.maximize().unwrap();
            pump(app, Duration::from_millis(400));
            assert!(real(hwnd).zoomed, "setup: not maximized");
        }
        if hide {
            main.hide().unwrap();
        } else {
            main.minimize().unwrap();
        }
        pump(app, Duration::from_millis(400));
        supervisor_restore(hwnd);
        pump(app, Duration::from_millis(600));
        let state = real(hwnd);
        assert!(state.visible && !state.iconic, "restore failed: {state:?}");
        state
    };

    let mut report = String::new();
    for (hide, maximized) in [(true, false), (false, false), (true, true), (false, true)] {
        let how = format!(
            "{}{}",
            if hide { "hide" } else { "minimize" },
            if maximized { " (maximized)" } else { "" }
        );
        for change in ["always_on_top", "minimize", "maximize"] {
            reset(&mut app);
            let restored = restored_from_outside(&mut app, hide, maximized);
            match change {
                "always_on_top" => main.set_always_on_top(true).unwrap(),
                "minimize" => main.minimize().unwrap(),
                _ => main.maximize().unwrap(),
            }
            pump(&mut app, Duration::from_millis(600));
            let after = real(hwnd);
            report += &format!("{how} -> {change}: restored={restored:?} after={after:?}\n");
            assert!(
                after.visible,
                "{how} -> {change}: the window vanished: {after:?}"
            );
            match change {
                "always_on_top" => {
                    assert!(
                        after.topmost && !after.iconic,
                        "{how} -> {change}: {after:?}"
                    );
                    assert_eq!(after.zoomed, restored.zoomed, "{how} -> {change}");
                }
                "minimize" => assert!(after.iconic, "{how} -> {change}: {after:?}"),
                _ => assert!(
                    after.zoomed && !after.iconic,
                    "{how} -> {change}: {after:?}"
                ),
            }
        }
    }
    eprintln!("{report}");

    // 記録をそろえても、位置、大きさ、最大化、常に手前、前面の窓は動かない。
    for maximized in [false, true] {
        reset(&mut app);
        if maximized {
            main.maximize().unwrap();
        }
        pump(&mut app, Duration::from_millis(600));
        let before = (
            real(hwnd),
            main.outer_position().unwrap(),
            main.outer_size().unwrap(),
        );
        let foreground = unsafe { GetForegroundWindow() } as usize;
        crate::webview_visibility::align_record(&handle);
        pump(&mut app, Duration::from_millis(600));
        let after = (
            real(hwnd),
            main.outer_position().unwrap(),
            main.outer_size().unwrap(),
        );
        assert_eq!(
            before, after,
            "aligning changed the window (maximized={maximized})"
        );
        assert_eq!(
            unsafe { GetForegroundWindow() } as usize,
            foreground,
            "aligning moved the foreground window (maximized={maximized})"
        );
    }
    // 隠れている間は何もしない。
    reset(&mut app);
    main.hide().unwrap();
    pump(&mut app, Duration::from_millis(400));
    crate::webview_visibility::align_record(&handle);
    pump(&mut app, Duration::from_millis(400));
    assert!(!real(hwnd).visible, "aligning showed a hidden window");

    main.destroy().unwrap();
    pump(&mut app, Duration::from_millis(200));
    app.cleanup_before_exit();
}
