use super::*;
use std::cell::RefCell;
use tray_icon::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
/// 表示中のトレイ。作り直すと、書いた内容の記録も新しくなるので、次の更新で必ず書く。
struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    written: Written,
}
/// 前回書いた内容。同じ内容は書き直さない。
#[derive(Default)]
struct Written(RefCell<Option<String>>);
impl Written {
    /// `write` が失敗した内容は覚えず、次の更新でまた書く。
    fn update(&self, text: &str, write: impl FnOnce() -> bool) {
        if self.0.borrow().as_deref() == Some(text) {
            return;
        }
        let written = write().then(|| text.to_owned());
        *self.0.borrow_mut() = written;
    }
    #[cfg(any(windows, test))]
    fn forget(&self) {
        *self.0.borrow_mut() = None;
    }
}
thread_local! { static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) }; }
pub(super) fn present() -> bool {
    TRAY.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|tray| tray.icon.rect().is_some())
    })
}
pub(super) fn create(app: &tauri::AppHandle) -> Result<(), String> {
    // Remove the old GUID before adding it again; dropping an old icon after
    // registration would delete the newly registered Shell icon as well.
    TRAY.with(|slot| {
        slot.borrow_mut().take();
    });
    let menu = Menu::new();
    let status = MenuItem::with_id("mon-resident-status", "待機中", false, None);
    let open = MenuItem::with_id("mon-resident-open", "メインを開く", true, None);
    let quit = MenuItem::with_id("mon-resident-quit", "終了", true, None);
    menu.append_items(&[&status, &PredefinedMenuItem::separator(), &open, &quit])
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let image = tauri::include_image!("icons/tray-template.png");
    #[cfg(windows)]
    let image = app
        .default_window_icon()
        .ok_or("常駐アイコンがありません")?;
    let icon = Icon::from_rgba(image.rgba().to_vec(), image.width(), image.height())
        .map_err(|e| e.to_string())?;
    // guid は Windows のトレイ登録だけが読む。状態への登録（probe が参照する）は両 OS で行う。
    #[cfg_attr(not(windows), allow(unused_variables))]
    let guid = {
        let state = app.state::<Residency>();
        let mut value = state.guid.lock().unwrap_or_else(|e| e.into_inner());
        value
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone()
    };
    let name = app.config().product_name.as_deref().unwrap_or("MinutesOn");
    let builder = TrayIconBuilder::new()
        .with_id("mon-resident")
        .with_menu(Box::new(menu))
        .with_tooltip(format!("{name} — 待機中"))
        .with_menu_on_left_click(false);
    // macOS ではテンプレートとして描き、メニューバーの明暗に合わせて色を変える。
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon);
    #[cfg(windows)]
    let builder = builder.with_guid(
        uuid::Uuid::parse_str(&guid)
            .map_err(|e| e.to_string())?
            .as_u128(),
    );
    let icon = builder
        .build()
        .map_err(|e| format!("常駐アイコンを登録できません: {e}"))?;
    #[cfg(windows)]
    windows::watch_tray_registration(&icon);
    TRAY.with(|slot| {
        *slot.borrow_mut() = Some(Tray {
            icon,
            status,
            written: Written::default(),
        });
    });
    if !app
        .state::<Residency>()
        .menu_installed
        .swap(true, Ordering::SeqCst)
    {
        app.on_menu_event(|app, event| match event.id().as_ref() {
            "mon-resident-open" => {
                let _ = restore(app);
            }
            "mon-resident-quit" => super::quit(app),
            _ => {}
        });
    }
    let handle = app.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let app = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                let _ = restore(&app);
            });
        }
    }));
    Ok(())
}
pub(super) fn status(app: &tauri::AppHandle) -> String {
    let session = app.state::<crate::session::SessionStore>().snapshot();
    if app.state::<crate::startup_attention::Startup>().blocked() {
        "要確認・起動の復旧".into()
    } else {
        match session.phase {
            crate::session::RecordingPhase::Error => "要確認・録音エラー".into(),
            crate::session::RecordingPhase::Saving => "録音を保存中".into(),
            crate::session::RecordingPhase::Stopping => "録音停止中".into(),
            crate::session::RecordingPhase::Preparing => "録音準備中".into(),
            crate::session::RecordingPhase::Recording => format!(
                "録音中 {:02}:{:02}:{:02}",
                session.elapsed_ms / 3_600_000,
                session.elapsed_ms / 60_000 % 60,
                session.elapsed_ms / 1000 % 60
            ),
            _ => {
                let (analysis, model) = app
                    .state::<crate::analysis_worker::AnalysisController>()
                    .close_activity()
                    .unwrap_or((false, false));
                let import = app
                    .state::<crate::import_controller::ImportController>()
                    .snapshot()
                    .is_ok_and(|s| s.busy);
                let data = app
                    .state::<crate::data_controller::DataController>()
                    .snapshot()
                    .is_ok_and(|s| s.busy);
                let test = app
                    .state::<crate::capture_test::CaptureTests>()
                    .snapshot(None)
                    .is_ok_and(|s| s.is_some_and(|s| s.is_busy()));
                if app.state::<crate::recording_recovery::Recovery>().busy() {
                    "録音を保存中".into()
                } else if analysis || model || import || data || test {
                    "処理中".into()
                } else {
                    "待機中".into()
                }
            }
        }
    }
}
pub(super) fn refresh(app: &tauri::AppHandle) {
    // Stable native GUID also permits an independent Shell existence check.
    #[cfg(windows)]
    let missing = !present();
    #[cfg(target_os = "macos")]
    let missing = TRAY.with(|slot| slot.borrow().is_none());
    if missing {
        let _ = create(app);
    }
    let status = app
        .state::<Residency>()
        .status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let name = app.config().product_name.as_deref().unwrap_or("MinutesOn");
    let tooltip = format!("{name} — {status}");
    TRAY.with(|slot| {
        if let Some(tray) = slot.borrow().as_ref() {
            #[cfg(windows)]
            if windows::take_tray_registered_again() {
                tray.written.forget();
            }
            tray.written.update(&tooltip, || {
                tray.status.set_text(&status);
                #[cfg(windows)]
                let shown = app
                    .state::<Residency>()
                    .guid
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_deref()
                    .is_some_and(|guid| {
                        windows::set_tray_tooltip(&tray.icon, guid, &tooltip).is_ok()
                    });
                #[cfg(target_os = "macos")]
                let shown = tray.icon.set_tooltip(Some(&tooltip)).is_ok();
                shown
            });
        }
    });
}
pub(super) fn remove() {
    TRAY.with(|slot| {
        slot.borrow_mut().take();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn unchanged_content_is_written_once_until_the_tray_is_registered_again() {
        let count = Cell::new(0);
        let write = |written: &Written, text: &str, succeeds: bool| {
            written.update(text, || {
                count.set(count.get() + 1);
                succeeds
            });
            count.get()
        };
        let written = Written::default();
        assert_eq!(write(&written, "待機中", true), 1);
        assert_eq!(write(&written, "待機中", true), 1);
        assert_eq!(write(&written, "処理中", true), 2);
        assert_eq!(write(&written, "待機中", true), 3);
        // 登録し直されたトレイには、同じ内容でも書く。
        written.forget();
        assert_eq!(write(&written, "待機中", true), 4);
        assert_eq!(write(&written, "待機中", true), 4);
        // 作り直したトレイは、記録を持たずに始まる。
        let written = Written::default();
        assert_eq!(write(&written, "待機中", true), 5);
        // 書けなかった内容は、書けるまで繰り返す。
        assert_eq!(write(&written, "処理中", false), 6);
        assert_eq!(write(&written, "処理中", true), 7);
        assert_eq!(write(&written, "処理中", true), 7);
    }
}
