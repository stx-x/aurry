#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

extern crate gpui_kit as gpui;

mod agent_cards;
mod agent_inspector;
mod agent_markdown;
mod agent_popovers;
mod agent_view;
mod airlock_diff_view;
mod ascii_pond;
mod chamber_workbench;
mod command_palette;
mod control_assistant;
mod control_security;
mod control_view;
mod ds;
mod export_studio_tabs;
mod export_view;
mod folio_inspector;
mod folio_view;
mod import_studio_tabs;
mod import_view;
mod latest_task;
mod omni_dock;
mod palette;
mod sheet_cell_actions;
mod sheet_chamber;
mod sheet_overlays;
mod sheet_profile;
mod sheet_spotlight;
mod sheet_view;
mod sql_lsp;
mod table_diff_modal;
mod ui_kit;
mod workspace;
mod workspace_agent;
mod workspace_agent_sessions;
mod workspace_editor;
mod workspace_io;
mod workspace_io_studio;
mod workspace_llm;
mod workspace_state;

use std::path::PathBuf;
use std::sync::Arc;

use aurry_core::{KernelHandle, WorkbenchKernel};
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
        ToggleAgentSpace,
        ToggleSqlChamber,
        ToggleSqlComment,
        OpenControlStage,
        EscapeBack,
        RunActiveSql,
        CopySelectionTsv,
        OpenSheetSearch,
        OpenCommandPalette,
    ]
);

fn main() {
    let launch_file = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.exists());

    let raw_kernel = WorkbenchKernel::bootstrap_default(launch_file)
        .expect("Aurry v4 核心引擎初始化失败");
    let kernel = KernelHandle::spawn(raw_kernel)
        .expect("启动单写者 KernelActor 并发内核失败");
    let allow_immediate_close = Arc::new(Mutex::new(false));

    gpui_kit::application()
        .with_assets(AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui_kit::init_font_families(cx);

            #[cfg(target_os = "macos")]
            cx.bind_keys([
                KeyBinding::new("cmd-q", QuitApp, None),
                KeyBinding::new("cmd-k", FocusOmniInput, None),
                KeyBinding::new("cmd-j", ToggleAgentSpace, None),
                KeyBinding::new("cmd-e", ToggleSqlChamber, None),
                KeyBinding::new("cmd-/", ToggleSqlComment, None),
                KeyBinding::new("cmd-,", OpenControlStage, None),
                KeyBinding::new("cmd-enter", RunActiveSql, None),
                KeyBinding::new("escape", EscapeBack, None),
                KeyBinding::new("cmd-f", OpenSheetSearch, None),
                KeyBinding::new("cmd-p", OpenCommandPalette, None),
                KeyBinding::new("cmd-shift-k", OpenCommandPalette, None),
                KeyBinding::new("cmd-c", CopySelectionTsv, Some("AurryWorkspace")),
            ]);

            #[cfg(not(target_os = "macos"))]
            cx.bind_keys([
                KeyBinding::new("alt-f4", QuitApp, None),
                KeyBinding::new("ctrl-q", QuitApp, None),
                KeyBinding::new("ctrl-k", FocusOmniInput, None),
                KeyBinding::new("ctrl-j", ToggleAgentSpace, None),
                KeyBinding::new("ctrl-e", ToggleSqlChamber, None),
                KeyBinding::new("ctrl-/", ToggleSqlComment, None),
                KeyBinding::new("ctrl-,", OpenControlStage, None),
                KeyBinding::new("ctrl-enter", RunActiveSql, None),
                KeyBinding::new("escape", EscapeBack, None),
                KeyBinding::new("ctrl-f", OpenSheetSearch, None),
                KeyBinding::new("ctrl-p", OpenCommandPalette, None),
                KeyBinding::new("ctrl-shift-k", OpenCommandPalette, None),
                KeyBinding::new("ctrl-c", CopySelectionTsv, Some("AurryWorkspace")),
            ]);

            let k_quit = kernel.clone();
            let allow_quit = allow_immediate_close.clone();
            cx.on_action(move |_: &QuitApp, cx| {
                // 铁律 1：无锁读取内存退场标记，永不因后台长查询阻塞退出快捷键
                if *allow_quit.lock() || !k_quit.needs_memory_close_prompt() {
                    k_quit.shutdown_graceful();
                    cx.quit();
                }
            });

            let bounds = Bounds::centered(None, size(px(1380.0), px(880.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Aurry".into()),
                    appears_transparent: true,
                    traffic_light_position: if cfg!(target_os = "macos") {
                        Some(point(px(14.0), px(13.0)))
                    } else {
                        None
                    },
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
