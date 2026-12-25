//! メイン画面が隠れている間は、WebView2 に「非表示」を伝える。WebView2 は子ウィンドウなので、
//! 親の収納や最小化を自分では知らず、描画もタイマーも表示中と同じように続く。
//!
//! ウィンドウを出し入れする呼び出し元ではなく、ウィンドウが受け取るメッセージで切り替える。
//! 見張りのプロセスは外から `ShowWindowAsync` で画面を出すため、呼び出し元に足す方式では漏れる。
//! 漏れると画面が出ないので、迷う場合と失敗した場合は「表示」に倒す。
//!
//! 外から出された画面は、tao の表示と最小化の記録が古いままになる。記録が古いと、最小化・最大化・
//! 常に手前などの表示指定を変えたとき、tao が記録に合わせて画面を隠す。そこで、画面に出た切り替わりを
//! 見つけたら、実際の状態を変えずに記録だけをそろえる（`align_record`）。
//!
//! 隠れた状態が続いたら、メモリの目標を LOW にする。WebView2 は手放せるメモリを手放し、
//! スクリプトは動き続ける。`TrySuspend` は、隠れている間の処理も止まるので使わない。
use std::{cell::Cell, rc::Rc};
use tauri::{AppHandle, Manager};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2_19, ICoreWebView2_8,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
};
use windows::core::Interface;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            IsIconic, IsWindowVisible, KillTimer, SetTimer, WA_INACTIVE, WM_ACTIVATE, WM_NCDESTROY,
            WM_SETFOCUS, WM_SIZE, WM_TIMER, WM_WINDOWPOSCHANGED,
        },
    },
};

#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod tests;

const SUBCLASS_ID: usize = 0x4d4f_4e56;
const TIMER_ID: usize = SUBCLASS_ID;
const CATEGORY: &str = "webview_visibility";
/// 画面から消えてから、WebView2 のメモリの目標を下げるまでの時間。
const LOW_MEMORY_AFTER_MS: u32 = 60_000;

/// 表示を切り替える相手。製品では WebView2 のコントローラー。
trait View {
    /// 今の表示状態。読めなければ `None`。
    fn visible(&self) -> Option<bool>;
    fn set_visible(&self, visible: bool) -> Result<(), String>;
    /// メモリの目標が LOW か。指定できない古いランタイムでは `Ok(None)`。
    fn low_memory(&self) -> Result<Option<bool>, String>;
    fn set_low_memory(&self, low: bool) -> Result<(), String>;
    fn playing_audio(&self) -> Result<bool, String>;
}

impl View for ICoreWebView2Controller {
    fn visible(&self) -> Option<bool> {
        let mut visible = windows::core::BOOL::default();
        // SAFETY: 出力先はこの呼び出しの間だけ使う局所変数。
        unsafe { self.IsVisible(&mut visible) }
            .ok()
            .map(|()| visible.as_bool())
    }
    fn set_visible(&self, visible: bool) -> Result<(), String> {
        // SAFETY: コントローラーはウィンドウと同じ UI スレッドだけで使う。
        unsafe { self.SetIsVisible(visible) }.map_err(|error| error.to_string())
    }
    fn low_memory(&self) -> Result<Option<bool>, String> {
        let Some(webview) = memory_target(self)? else {
            return Ok(None);
        };
        let mut level = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL::default();
        // SAFETY: 出力先はこの呼び出しの間だけ使う局所変数。
        unsafe { webview.MemoryUsageTargetLevel(&mut level) }.map_err(|error| error.to_string())?;
        Ok(Some(level == COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW))
    }
    fn set_low_memory(&self, low: bool) -> Result<(), String> {
        let webview = memory_target(self)?.ok_or("メモリの目標を指定できません")?;
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        // SAFETY: コントローラーと同じ UI スレッドで呼ぶ。
        unsafe { webview.SetMemoryUsageTargetLevel(level) }.map_err(|error| error.to_string())
    }
    fn playing_audio(&self) -> Result<bool, String> {
        let mut playing = windows::core::BOOL::default();
        // SAFETY: 出力先はこの呼び出しの間だけ使う局所変数。
        unsafe {
            self.CoreWebView2()
                .and_then(|webview| webview.cast::<ICoreWebView2_8>())
                .and_then(|webview| webview.IsDocumentPlayingAudio(&mut playing))
        }
        .map_err(|error| error.to_string())?;
        Ok(playing.as_bool())
    }
}

/// メモリの目標を指定できる版の WebView。古いランタイムにはないので `None`。
fn memory_target(controller: &ICoreWebView2Controller) -> Result<Option<ICoreWebView2_19>, String> {
    // SAFETY: コントローラーと同じ UI スレッドで呼ぶ。
    let webview = unsafe { controller.CoreWebView2() }.map_err(|error| error.to_string())?;
    Ok(webview.cast().ok())
}

fn wanted(window_visible: bool, minimized: bool) -> bool {
    window_visible && !minimized
}

fn on_screen(window: HWND) -> bool {
    // SAFETY: 読み取りだけで、無効なハンドルには 0 が返る。
    unsafe { wanted(IsWindowVisible(window) != 0, IsIconic(window) != 0) }
}

fn report(state: &str, error: Option<&str>) {
    // テストには内部ログの保存先がないので、実機テストを --nocapture で追えるように出す。
    #[cfg(test)]
    eprintln!("{CATEGORY}: {state} {}", error.unwrap_or_default());
    crate::internal_logs::phase(CATEGORY, None, None, state, error);
}

fn set_memory(view: &dyn View, low: bool) {
    match view.set_low_memory(low) {
        Ok(()) => report(if low { "low_memory" } else { "normal_memory" }, None),
        Err(error) => {
            report("failed", Some(&error));
            if low {
                let _ = view.set_low_memory(false);
            }
        }
    }
}

/// メモリの目標を `low` にする。今の値を読めなければ、通常に倒す。
fn target_memory(view: &dyn View, low: bool) {
    match view.low_memory() {
        Ok(None) => {}
        Ok(Some(current)) if current == low => {}
        Ok(Some(_)) => set_memory(view, low),
        Err(error) => {
            report("failed", Some(&error));
            let _ = view.set_low_memory(false);
        }
    }
}

/// 隠れた状態が続いたときに呼ぶ。音声の再生中は通常のままにする。
fn lower(view: &dyn View) {
    let playing = view.playing_audio().unwrap_or_else(|error| {
        report("failed", Some(&error));
        true
    });
    target_memory(view, !playing);
}

fn apply(view: &dyn View, visible: bool) {
    let current = view.visible();
    let target = visible || current.is_none();
    // 表示へ戻すときは、先にメモリの目標を通常にする。
    if target {
        target_memory(view, false);
    }
    if current == Some(target) {
        return;
    }
    match view.set_visible(target) {
        Ok(()) => report(if target { "visible" } else { "hidden" }, None),
        Err(error) => {
            report("failed", Some(&error));
            if !target {
                let _ = view.set_visible(true);
            }
        }
    }
}

/// ウィンドウに付ける状態。
struct Watch {
    view: Rc<dyn View>,
    low_after_ms: u32,
    /// メモリの目標を下げるタイマーが動いているか。
    waiting: Cell<bool>,
    /// 直前に見た、画面にあるか。隠れていた画面が出た切り替わりを見つけるのに使う。
    shown: Cell<bool>,
    /// 隠れていた画面が出たときに呼ぶ。呼び出し中にウィンドウを操作してよいように、後で実行する。
    align: Rc<dyn Fn()>,
}

/// 表示を合わせ、隠れた時点からタイマーを数える。
unsafe fn update(window: HWND, watch: &Watch, visible: bool) {
    apply(&*watch.view, visible);
    // 切り替わりのときだけ呼ぶ。そろえる処理が位置の通知を起こしても、画面にある間は繰り返さない。
    let now = on_screen(window);
    if !watch.shown.replace(now) && now {
        (watch.align)();
    }
    let hidden = !on_screen(window) && watch.view.visible() == Some(false);
    // 隠れたままのメッセージでは、数え直さない。
    if hidden == watch.waiting.get() {
        return;
    }
    if hidden {
        // SAFETY: このウィンドウを持つスレッドで呼ぶ。タイマーは表示に戻るまで繰り返し、
        // 再生が終わった後や、再生が始まった後の状態にも合わせる。
        let started = unsafe { SetTimer(window, TIMER_ID, watch.low_after_ms, None) } != 0;
        watch.waiting.set(started);
        if !started {
            report(
                "failed",
                Some("メモリの目標を下げるタイマーを開始できません"),
            );
        }
    } else {
        // SAFETY: このウィンドウに掛けたタイマーだけを止める。
        unsafe { KillTimer(window, TIMER_ID) };
        watch.waiting.set(false);
    }
}

/// ウィンドウと同じスレッドで呼ぶ。`view` はウィンドウが壊れるまで保持する。
unsafe fn attach(
    window: HWND,
    view: Rc<dyn View>,
    low_after_ms: u32,
    align: Rc<dyn Fn()>,
) -> Result<(), String> {
    let watch = Rc::new(Watch {
        view,
        low_after_ms,
        waiting: Cell::new(false),
        shown: Cell::new(on_screen(window)),
        align,
    });
    let data = Box::into_raw(Box::new(watch.clone()));
    // SAFETY: `data` は WM_NCDESTROY でだけ解放する。
    if unsafe { SetWindowSubclass(window, Some(procedure), SUBCLASS_ID, data as usize) } == 0 {
        // SAFETY: 登録に失敗したので、所有はここに残っている。
        drop(unsafe { Box::from_raw(data) });
        return Err("画面の表示状態の監視を登録できません".into());
    }
    // SAFETY: 呼び出し元と同じスレッド。
    unsafe { update(window, &watch, on_screen(window)) };
    Ok(())
}

/// 切り替えのメッセージが届かなかった分を、今の状態に合わせる。画面にあるのに空白のままになる
/// ことと、画面にないのに表示のままになることの両方を直す。並行してウィンドウを操作していると、
/// Windows は位置の通知を送らずに最小化することがある。
unsafe fn reconcile_window(window: HWND) {
    let mut data = 0;
    // SAFETY: 同じスレッドで登録した自分の登録だけを読む。
    if unsafe { GetWindowSubclass(window, Some(procedure), SUBCLASS_ID, &mut data) } != 0 {
        // SAFETY: 登録されている間、`data` は有効な `Box<Rc<Watch>>`。
        let watch = unsafe { (*(data as *const Rc<Watch>)).clone() };
        // SAFETY: 呼び出し元と同じスレッド。
        unsafe { update(window, &watch, on_screen(window)) };
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        // SAFETY: 登録を外してから、`attach` が渡した所有を一度だけ回収する。
        unsafe {
            RemoveWindowSubclass(window, Some(procedure), SUBCLASS_ID);
            drop(Box::from_raw(data as *mut Rc<Watch>));
            return DefSubclassProc(window, message, wparam, lparam);
        }
    }
    // 切り替えの呼び出し中にこの手続きへ再入しても無効にならないよう、参照を複製して使う。
    // SAFETY: 登録されている間、`data` は有効な `Box<Rc<Watch>>`。
    let watch = unsafe { (*(data as *const Rc<Watch>)).clone() };
    if message == WM_TIMER && wparam == TIMER_ID {
        if !on_screen(window) && watch.view.visible() == Some(false) {
            lower(&*watch.view);
        }
        return 0;
    }
    // 復帰ではフォーカスの移動が位置の通知より先に来る。非表示のままでは WebView へ
    // フォーカスを移せないので、wry の処理より先に表示へ戻す。
    let activated = message == WM_SETFOCUS
        || message == WM_ACTIVATE
            && (wparam & 0xffff) as u32 != WA_INACTIVE
            // SAFETY: 読み取りだけ。
            && unsafe { IsIconic(window) } == 0;
    if activated {
        // SAFETY: 手続きはウィンドウのスレッドで実行される。
        unsafe { update(window, &watch, true) };
    }
    // SAFETY: 受け取った引数をそのまま次の処理へ渡す。
    let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
    // 収納・最小化・復帰のどれも、ここを通る。メッセージの中身ではなく今の状態を読む。
    if matches!(message, WM_WINDOWPOSCHANGED | WM_SIZE) {
        // SAFETY: 手続きはウィンドウのスレッドで実行される。
        unsafe { update(window, &watch, on_screen(window)) };
    }
    result
}

fn main_window(app: &AppHandle) -> Result<(tauri::WebviewWindow, HWND), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("メイン画面がありません")?;
    let window = main.hwnd().map_err(|error| error.to_string())?.0;
    Ok((main, window))
}

/// 起動時に 1 回呼ぶ。対象はメイン画面だけ。失敗した場合は、常に表示のまま動く。
pub(crate) fn install(app: &AppHandle) {
    install_after(app, LOW_MEMORY_AFTER_MS);
}

fn install_after(app: &AppHandle, low_after_ms: u32) {
    let handle = app.clone();
    let result = main_window(app).and_then(|(main, window)| {
        let window = window as usize;
        main.with_webview(move |webview| {
            // SAFETY: `with_webview` はウィンドウを持つ UI スレッドで実行される。
            let align: Rc<dyn Fn()> = Rc::new(move || {
                let app = handle.clone();
                let _ = handle.run_on_main_thread(move || align_record(&app));
            });
            if let Err(error) = unsafe {
                attach(
                    window as HWND,
                    Rc::new(webview.controller()),
                    low_after_ms,
                    align,
                )
            } {
                report("failed", Some(&error));
            }
        })
        .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        report("failed", Some(&error));
    }
}

/// 外から出された画面について、tao の記録を実際の状態にそろえる。見張りのプロセスは
/// `ShowWindowAsync` で出すので、記録が「非表示」や「最小化」のまま残る。その状態で表示指定を
/// 変えると、tao は記録に合わせて画面を隠す。
///
/// 実際の状態は変えない。画面にあって最小化されていないときだけ、`show` と `unminimize` を呼ぶ。
/// tao は `unminimize` で記録を `IsIconic` の結果に置き換えるだけで、最大化は解かない。
/// 位置、大きさ、最大化、常に手前、フォーカスは動かさない。UI スレッドで呼ぶ。
fn align_record(app: &AppHandle) {
    let Ok((main, window)) = main_window(app) else {
        return;
    };
    // 実行までの間に、また隠された場合は何もしない。
    if !on_screen(window) {
        return;
    }
    let result = crate::recorder_panel::with_main_restore(app, || {
        main.show()
            .and_then(|_| main.unminimize())
            .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        report("failed", Some(&error));
    }
}

/// UI スレッドの定期処理から呼ぶ。
pub(crate) fn reconcile(app: &AppHandle) {
    if let Ok((_, window)) = main_window(app) {
        // SAFETY: 呼び出し元は UI スレッド。
        unsafe { reconcile_window(window) };
    }
}
