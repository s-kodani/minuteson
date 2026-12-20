//! メイン画面が隠れている間は、WebView2 に「非表示」を伝える。WebView2 は子ウィンドウなので、
//! 親の収納や最小化を自分では知らず、描画もタイマーも表示中と同じように続く。
//!
//! ウィンドウを出し入れする呼び出し元ではなく、ウィンドウが受け取るメッセージで切り替える。
//! 見張りのプロセスは外から `ShowWindowAsync` で画面を出すため、呼び出し元に足す方式では漏れる。
//! 漏れると画面が出ないので、迷う場合と失敗した場合は「表示」に倒す。
use std::rc::Rc;
use tauri::{AppHandle, Manager};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            IsIconic, IsWindowVisible, WA_INACTIVE, WM_ACTIVATE, WM_NCDESTROY, WM_SETFOCUS,
            WM_SIZE, WM_WINDOWPOSCHANGED,
        },
    },
};

#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod tests;

const SUBCLASS_ID: usize = 0x4d4f_4e56;
const CATEGORY: &str = "webview_visibility";

/// 表示を切り替える相手。製品では WebView2 のコントローラー。
trait View {
    /// 今の表示状態。読めなければ `None`。
    fn visible(&self) -> Option<bool>;
    fn set_visible(&self, visible: bool) -> Result<(), String>;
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
}

fn wanted(window_visible: bool, minimized: bool) -> bool {
    window_visible && !minimized
}

fn on_screen(window: HWND) -> bool {
    // SAFETY: 読み取りだけで、無効なハンドルには 0 が返る。
    unsafe { wanted(IsWindowVisible(window) != 0, IsIconic(window) != 0) }
}

fn report(state: &str, error: Option<&str>) {
    crate::internal_logs::phase(CATEGORY, None, None, state, error);
}

fn apply(view: &dyn View, visible: bool) {
    let current = view.visible();
    let target = visible || current.is_none();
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

/// ウィンドウと同じスレッドで呼ぶ。`view` はウィンドウが壊れるまで保持する。
unsafe fn attach(window: HWND, view: Rc<dyn View>) -> Result<(), String> {
    let data = Box::into_raw(Box::new(view.clone()));
    // SAFETY: `data` は WM_NCDESTROY でだけ解放する。
    if unsafe { SetWindowSubclass(window, Some(procedure), SUBCLASS_ID, data as usize) } == 0 {
        // SAFETY: 登録に失敗したので、所有はここに残っている。
        drop(unsafe { Box::from_raw(data) });
        return Err("画面の表示状態の監視を登録できません".into());
    }
    apply(&*view, on_screen(window));
    Ok(())
}

/// 切り替えのメッセージを取りこぼしても、画面にあるウィンドウが空白のままにならないようにする。
/// 表示へ戻す向きにだけ働く。
unsafe fn recover_window(window: HWND) {
    let mut data = 0;
    // SAFETY: 同じスレッドで登録した自分の登録だけを読む。
    if unsafe { GetWindowSubclass(window, Some(procedure), SUBCLASS_ID, &mut data) } != 0
        && on_screen(window)
    {
        // SAFETY: 登録されている間、`data` は有効な `Box<Rc<dyn View>>`。
        let view = unsafe { (*(data as *const Rc<dyn View>)).clone() };
        apply(&*view, true);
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
            drop(Box::from_raw(data as *mut Rc<dyn View>));
            return DefSubclassProc(window, message, wparam, lparam);
        }
    }
    // 切り替えの呼び出し中にこの手続きへ再入しても無効にならないよう、参照を複製して使う。
    // SAFETY: 登録されている間、`data` は有効な `Box<Rc<dyn View>>`。
    let view = unsafe { (*(data as *const Rc<dyn View>)).clone() };
    // 復帰ではフォーカスの移動が位置の通知より先に来る。非表示のままでは WebView へ
    // フォーカスを移せないので、wry の処理より先に表示へ戻す。
    let activated = message == WM_SETFOCUS
        || message == WM_ACTIVATE
            && (wparam & 0xffff) as u32 != WA_INACTIVE
            // SAFETY: 読み取りだけ。
            && unsafe { IsIconic(window) } == 0;
    if activated {
        apply(&*view, true);
    }
    // SAFETY: 受け取った引数をそのまま次の処理へ渡す。
    let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
    // 収納・最小化・復帰のどれも、ここを通る。メッセージの中身ではなく今の状態を読む。
    if matches!(message, WM_WINDOWPOSCHANGED | WM_SIZE) {
        apply(&*view, on_screen(window));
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
    let result = main_window(app).and_then(|(main, window)| {
        let window = window as usize;
        main.with_webview(move |webview| {
            // SAFETY: `with_webview` はウィンドウを持つ UI スレッドで実行される。
            if let Err(error) = unsafe { attach(window as HWND, Rc::new(webview.controller())) } {
                report("failed", Some(&error));
            }
        })
        .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        report("failed", Some(&error));
    }
}

/// UI スレッドの定期処理から呼ぶ。
pub(crate) fn recover(app: &AppHandle) {
    if let Ok((_, window)) = main_window(app) {
        // SAFETY: 呼び出し元は UI スレッド。
        unsafe { recover_window(window) };
    }
}
