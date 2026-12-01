extern crate gpui_kit as gpui;

mod control_view;
mod folio_view;
mod omni_dock;
mod palette;
mod sheet_view;
mod sql_lsp;
mod ui_kit;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

use aurry_core::WorkbenchKernel;
use gpui_kit::assets::AllAssets;
use gpui_kit::base::Root;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use parking_lot::Mutex;
use workspace::AurryWorkspace;

actions!(
    aurry,
    [
        QuitApp,
        FocusOmniInput,
        ToggleSqlChamber,
        OpenControlStage,
        EscapeBack,
        RunActiveSql,
        CopySelectionTsv,
    ]
);

fn main() {
    let launch_file = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.exists());

    let kernel = Arc::new(Mutex::new(
        WorkbenchKernel::bootstrap_default(launch_file)
            .expect("Aurry v4 核心引擎初始化失败"),
    ));
    let allow_immediate_close = Arc::new(Mutex::new(false));

    gpui_kit::application()
        .with_assets(AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            cx.bind_keys([
                KeyBinding::new("cmd-q", QuitApp, None),
                KeyBinding::new("cmd-k", FocusOmniInput, None),
                KeyBinding::new("cmd-/", ToggleSqlChamber, None),
                KeyBinding::new("cmd-,", OpenControlStage, None),
                KeyBinding::new("cmd-enter", RunActiveSql, None),
                KeyBinding::new("escape", EscapeBack, None),
                KeyBinding::new("cmd-c", CopySelectionTsv, Some("AurryWorkspace")),
            ]);

            let k_quit = kernel.clone();
            let allow_quit = allow_immediate_close.clone();
            cx.on_action(move |_: &QuitApp, cx| {
                if *allow_quit.lock() || !k_quit.lock().needs_memory_close_prompt() {
                    let _ = k_quit.lock().shutdown();
                    cx.quit();
                }
            });

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Aurry".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(15.0), px(14.0))),
                }),
                window_min_size: Some(size(px(980.0), px(640.0))),
                ..TitleBar::window_options()
            };

            let kernel_win = kernel.clone();
            let allow_win = allow_immediate_close.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                let workspace =
                    cx.new(|cx| AurryWorkspace::new(kernel_win, allow_win, window, cx));
                cx.new(|cx| Root::new(workspace, window, cx))
            })
            .expect("无法创建 Aurry 主窗口");

            cx.activate(true);
        });
}
