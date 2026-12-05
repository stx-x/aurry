//! 设置中心 · 运行限额与策略配置（全软件内部限额统一可视化调整与一键放开）

use aurry_proto::{RuntimeLimits, WorkbenchAction};
use gpui_kit::assets::IconName;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    /// 模块四：运行限额与策略（文件夹扫描 / QuickJS 沙箱 / 大模型配额与超时 / 分组下限 / DuckDB 算力）
    pub(crate) fn render_limits_module(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lim = self.snapshot.settings.runtime_limits.clone();
        let k_floor = self.snapshot.settings.airlock_k_floor;
        let ctx_tbl_lim = self.snapshot.settings.llm_config.context_table_limit;

        let depth_txt = fmt_zero_or(lim.import_max_folder_depth as u64, "不限层数", "层");
        let zip_txt = fmt_mb_or_unlimited(lim.import_max_zip_entry_mb, "不限大小");
        let xl_sample_txt = fmt_zero_or(lim.import_excel_sample_rows as u64, "全表采样", "行");
        let big_csv_txt = fmt_mb_or_unlimited(lim.import_big_csv_threshold_mb, "始终流式");

        let js_mem_txt = fmt_mb_or_unlimited(lim.js_memory_limit_mb as u64, "不限内存");
        let js_stack_txt = fmt_mb_or_unlimited(lim.js_stack_limit_mb as u64, "不限栈深");
        let js_wb_to_txt = fmt_zero_or(lim.js_workbench_timeout_secs, "不限时", "秒");
        let js_clean_to_txt = fmt_zero_or(lim.js_clean_timeout_secs, "不限时", "秒");
        let js_rows_txt = fmt_rows_or_unlimited(lim.js_max_sql_rows);
        let js_calls_txt = fmt_zero_or(lim.js_max_bridge_calls as u64, "不限次数", "次");

        let llm_rows_txt = fmt_zero_or(lim.llm_sql_preview_rows as u64, "自动分级", "行");
        let llm_cell_txt = fmt_zero_or(lim.llm_cell_max_chars as u64, "自动分级", "字");
        let llm_out_c_txt = fmt_chars_or_auto(lim.llm_stdout_max_chars);
        let llm_out_l_txt = fmt_zero_or(lim.llm_stdout_max_lines as u64, "自动分级", "行");
        let llm_tbl_txt = fmt_zero_or(ctx_tbl_lim as u64, "全部不限", "表");
        let llm_conn_txt = format!("{}秒", lim.llm_connect_timeout_secs);
        let llm_read_txt = fmt_zero_or(lim.llm_read_timeout_secs, "不限时", "秒");
        let llm_retry_txt = format!("{}次", lim.llm_max_retries);

        let k_txt = if k_floor <= 1 {
            "关闭（不限）".to_string()
        } else {
            format!("至少 {} 人", k_floor)
        };
        let synth_txt = format!("{}行", lim.synth_shadow_rows);
        let dna_txt = fmt_zero_or(lim.dna_sample_rows, "全表（上限20万）", "行");

        let duck_mem_txt = fmt_mb_or_unlimited(lim.duckdb_memory_limit_mb, "自动按内存适配");
        let duck_th_txt = fmt_zero_or(lim.duckdb_threads as u64, "自动按核心适配", "线程");

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(20.0))
            // ── 顶部快捷总控条：一键恢复默认 / 一键全面放开 ──────────────────────
            .child(
                Self::glass_pane(Some(pal.accent), pal).child(
                    div()
                        .p(px(22.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.0))
                        .child(Self::pane_header(
                            "全部运行限额集中调控",
                            "所有内部默认保护阈值均可自由放宽或关闭，避免软件自身限制业务操作；修改即时持久化生效",
                            pal.accent,
                            pal,
                            ts,
                        ))
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .id("limits-reset-defaults")
                                        .cursor_pointer()
                                        .px(px(13.0))
                                        .py(px(7.0))
                                        .rounded(px(9.0))
                                        .bg(pal.glass_pill)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .hover(|s| s.border_color(pal.accent).text_color(pal.ink_primary))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.5))
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::UpdateRuntimeLimits(RuntimeLimits::default()),
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.apply_action(
                                                WorkbenchAction::SetAirlockKFloor(5),
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            let mut cfg = this.snapshot.settings.llm_config.clone();
                                            cfg.context_table_limit = 16;
                                            this.apply_action(
                                                WorkbenchAction::UpdateLlmConfig { config: cfg, api_key: None },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast("已恢复全部稳健默认运行限额", cx);
                                        }))
                                        .child(vec_icon(IconName::RefreshCw, 12.0, pal.ink_muted))
                                        .child("恢复稳健默认"),
                                )
                                .child(
                                    div()
                                        .id("limits-unrestricted-preset")
                                        .cursor_pointer()
                                        .px(px(13.0))
                                        .py(px(7.0))
                                        .rounded(px(9.0))
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .hover(|s| s.opacity(0.88))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.5))
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.apply_action(
                                                WorkbenchAction::UpdateRuntimeLimits(RuntimeLimits::unrestricted()),
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.apply_action(
                                                WorkbenchAction::SetAirlockKFloor(0),
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            let mut cfg = this.snapshot.settings.llm_config.clone();
                                            cfg.context_table_limit = 0;
                                            cfg.max_steps = 0;
                                            this.apply_action(
                                                WorkbenchAction::UpdateLlmConfig { config: cfg, api_key: None },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast("已一键放开目录深度、沙箱、分组人数与读取超时限制", cx);
                                        }))
                                        .child(vec_icon(IconName::Sparkles, 12.0, pal.accent))
                                        .child("一键全面放开"),
                                ),
                        ),
                ),
            )
            // ── 玻璃舱 1：批量导入与目录扫描 ──────────────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(div().p(px(22.0)).child(Self::pane_header(
                        "批量导入与目录扫描",
                        "控制拖入文件夹的递归层数、压缩包体积限制与大文件自动流式门槛",
                        pal.accent,
                        pal,
                        ts,
                    )))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_stepper_row(
                        "lim-depth",
                        "文件夹递归扫描深度",
                        "拖入整文件夹时向下扫描的子目录层数；设为「不限」可递归扫描全部多层嵌套目录",
                        &depth_txt,
                        lim.import_max_folder_depth as u64,
                        &[(0, "不限"), (2, "2层"), (5, "5层"), (10, "10层")],
                        1,
                        64,
                        |l, v| l.import_max_folder_depth = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-zip",
                        "ZIP 压缩包内单文件体积上限",
                        "超过该体积的压缩包内成员将被跳过；处理超大台账归档包时可调大或设为「不限」",
                        &zip_txt,
                        lim.import_max_zip_entry_mb,
                        &[(0, "不限"), (128, "128 MB"), (512, "512 MB"), (2048, "2 GB")],
                        |l, v| l.import_max_zip_entry_mb = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-xlsample",
                        "Excel 表头与列类型推断采样行数",
                        "导入大 Excel 时读取前多少行用于判断表头和字段类型；后段出现文本混排时可调大",
                        &xl_sample_txt,
                        lim.import_excel_sample_rows as u64,
                        &[(0, "全表"), (600, "600行"), (2000, "2000行"), (10000, "1万行")],
                        |l, v| l.import_excel_sample_rows = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-bigcsv",
                        "大 CSV / TSV 自动流式直读门槛",
                        "文件大于该体积时自动切入零拷贝流式直读；设为「始终流式」可让全部 CSV 支持外链视图",
                        &big_csv_txt,
                        lim.import_big_csv_threshold_mb,
                        &[(0, "始终流式"), (2, "2 MB"), (10, "10 MB"), (50, "50 MB")],
                        |l, v| l.import_big_csv_threshold_mb = v,
                        pal,
                        ts,
                        cx,
                    )),
            )
            // ── 玻璃舱 2：QuickJS 离线脚本沙箱 ───────────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(div().p(px(22.0)).child(Self::pane_header(
                        "QuickJS 离线脚本沙箱",
                        "调控内置脚本引擎的内存、栈深、超时时间、单次读表行数与桥接调用次数",
                        pal.pulse,
                        pal,
                        ts,
                    )))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jsmem",
                        "沙箱内存上限",
                        "复杂清洗或处理数十万行明细时若触发内存不足，可调高或设为「不限」",
                        &js_mem_txt,
                        lim.js_memory_limit_mb as u64,
                        &[(0, "不限"), (128, "128 MB"), (256, "256 MB"), (512, "512 MB"), (1024, "1 GB")],
                        |l, v| l.js_memory_limit_mb = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jsstack",
                        "脚本调用栈上限",
                        "深度递归数据处理或树形汇总时可调大栈空间或设为「不限」",
                        &js_stack_txt,
                        lim.js_stack_limit_mb as u64,
                        &[(0, "不限"), (2, "2 MB"), (8, "8 MB"), (16, "16 MB")],
                        |l, v| l.js_stack_limit_mb = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jswb-to",
                        "多步分析剧本超时时间",
                        "运行本地核查剧本与个人 /口令 时的最长等待秒数；默认不限时，可随时点击停止中断",
                        &js_wb_to_txt,
                        lim.js_workbench_timeout_secs,
                        &[(0, "不限"), (30, "30秒"), (120, "120秒"), (300, "300秒")],
                        |l, v| l.js_workbench_timeout_secs = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jsclean-to",
                        "单表清洗脚本超时时间",
                        "单表批处理清洗脚本的最长运行秒数；处理大表时可调高或设为「不限」",
                        &js_clean_to_txt,
                        lim.js_clean_timeout_secs,
                        &[(0, "不限"), (12, "12秒"), (60, "60秒"), (300, "300秒")],
                        |l, v| l.js_clean_timeout_secs = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jsrows",
                        "脚本单次读表 / SQL 返回行数上限",
                        "限制脚本一次拉入内存的最大行数；设为「不限」最高支持单次拉取 500 万行",
                        &js_rows_txt,
                        lim.js_max_sql_rows,
                        &[(0, "不限"), (100_000, "10万行"), (500_000, "50万行"), (1_000_000, "100万行")],
                        |l, v| l.js_max_sql_rows = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-jscalls",
                        "单次剧本桥接调用次数上限",
                        "限制脚本循环调用 SQL / 建表 / 导出的总次数；设为「不限」适合多表循环核查",
                        &js_calls_txt,
                        lim.js_max_bridge_calls as u64,
                        &[(0, "不限"), (100, "100次"), (500, "500次"), (2000, "2000次")],
                        |l, v| l.js_max_bridge_calls = v as usize,
                        pal,
                        ts,
                        cx,
                    )),
            )
            // ── 玻璃舱 3：大模型接收范围与网络超时 ───────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(div().p(px(22.0)).child(Self::pane_header(
                        "大模型接收数据范围与网络超时",
                        "自由调节查询结果、脚本日志传给大模型的行数与字数上限，以及慢速推理模型的网络等待时间",
                        pal.accent,
                        pal,
                        ts,
                    )))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_stepper_row(
                        "lim-llm-rows",
                        "SQL 查询发给大模型的预览行数",
                        "默认按公网含密 12 行 / 普通 20 行 / 内网 60 行自动分级；手动指定后立即覆盖",
                        &llm_rows_txt,
                        lim.llm_sql_preview_rows as u64,
                        &[(0, "自动"), (20, "20行"), (50, "50行"), (100, "100行"), (300, "300行")],
                        10,
                        2_000,
                        |l, v| l.llm_sql_preview_rows = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-cell",
                        "发给大模型的单格最大字符数",
                        "长备注、诊断说明或文书摘要较长时可调高，避免大模型只看到前 80 字",
                        &llm_cell_txt,
                        lim.llm_cell_max_chars as u64,
                        &[(0, "自动"), (80, "80字"), (200, "200字"), (500, "500字"), (2000, "2000字")],
                        |l, v| l.llm_cell_max_chars = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-outc",
                        "脚本输出发给大模型的字符上限",
                        "QuickJS 执行完成后允许回传给大模型的日志总字数（涉密值仍严格先脱敏再发出）",
                        &llm_out_c_txt,
                        lim.llm_stdout_max_chars as u64,
                        &[(0, "自动"), (8_000, "8K"), (32_000, "32K"), (128_000, "128K"), (512_000, "512K")],
                        |l, v| l.llm_stdout_max_chars = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-outl",
                        "脚本输出发给大模型的行数上限",
                        "控制脚本打印的多行明细或汇总表最多向大模型传递多少行",
                        &llm_out_l_txt,
                        lim.llm_stdout_max_lines as u64,
                        &[(0, "自动"), (100, "100行"), (500, "500行"), (2_000, "2000行"), (10_000, "1万行")],
                        |l, v| l.llm_stdout_max_lines = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_context_table_limit_row(&llm_tbl_txt, ctx_tbl_lim, pal, ts, cx))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-conn",
                        "大模型连接建立超时",
                        "内网代理或跨境链路握手较慢时可调高",
                        &llm_conn_txt,
                        lim.llm_connect_timeout_secs,
                        &[(10, "10秒"), (20, "20秒"), (60, "60秒"), (120, "120秒")],
                        |l, v| l.llm_connect_timeout_secs = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-read",
                        "大模型流式响应读取超时",
                        "深度思考模型长时间推理时若中途断流，建议调高或设为「不限」",
                        &llm_read_txt,
                        lim.llm_read_timeout_secs,
                        &[(0, "不限"), (60, "60秒"), (180, "180秒"), (600, "600秒")],
                        |l, v| l.llm_read_timeout_secs = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-llm-retry",
                        "网络抖动与限流自动重试次数",
                        "遇 HTTP 429/502/503/504 或连接中断时的自动重试上限",
                        &llm_retry_txt,
                        lim.llm_max_retries as u64,
                        &[(1, "1次"), (3, "3次"), (5, "5次"), (8, "8次")],
                        |l, v| l.llm_max_retries = v as usize,
                        pal,
                        ts,
                        cx,
                    )),
            )
            // ── 玻璃舱 4：隐私脱敏与抽样阈值 ──────────────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(div().p(px(22.0)).child(Self::pane_header(
                        "分组最少人数与脱敏抽样阈值",
                        "按实际审计合规尺度调节最小分组人数限制、仿真表规模与结构特征抽样行数",
                        pal.jade_ok,
                        pal,
                        ts,
                    )))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_k_floor_row(&k_txt, k_floor, pal, ts, cx))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-synth",
                        "绝密零知识仿真表生成行数",
                        "最高机密档位下自动合成的仿真假表行数，越大越贴近真实分布形态",
                        &synth_txt,
                        lim.synth_shadow_rows as u64,
                        &[(100, "100行"), (200, "200行"), (500, "500行"), (2000, "2000行")],
                        |l, v| l.synth_shadow_rows = v as usize,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-dna",
                        "表结构特征（DNA）扫描抽样行数",
                        "检测脏格式、空格、金额币种和日期混排时的抽样行数；设为「全表」最多扫描 20 万行",
                        &dna_txt,
                        lim.dna_sample_rows,
                        &[(0, "全表"), (2_000, "2000行"), (10_000, "1万行"), (50_000, "5万行")],
                        |l, v| l.dna_sample_rows = v,
                        pal,
                        ts,
                        cx,
                    )),
            )
            // ── 玻璃舱 5：本地数据库算力配额 ──────────────────────────────────────
            .child(
                Self::glass_pane(None, pal)
                    .child(div().p(px(22.0)).child(Self::pane_header(
                        "本地引擎算力配额（DuckDB）",
                        "默认按本机物理内存与 CPU 核心数自动调优；高配工作站可手动放大内存和并发线程",
                        pal.amber_warn,
                        pal,
                        ts,
                    )))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-duckmem",
                        "本地引擎内存上限",
                        "修改后立即在当前工作区生效；超大表多表关联时可按本机内存调高",
                        &duck_mem_txt,
                        lim.duckdb_memory_limit_mb,
                        &[(0, "自动"), (4096, "4 GB"), (8192, "8 GB"), (16384, "16 GB"), (32768, "32 GB")],
                        |l, v| l.duckdb_memory_limit_mb = v,
                        pal,
                        ts,
                        cx,
                    ))
                    .child(div().h(px(1.0)).w_full().bg(pal.hairline))
                    .child(self.render_limit_choice_row(
                        "lim-duckth",
                        "并行计算线程数",
                        "修改后立即生效；若希望查询时电脑保持极低风扇噪音可设为 2~4 线程",
                        &duck_th_txt,
                        lim.duckdb_threads as u64,
                        &[(0, "自动"), (2, "2核"), (4, "4核"), (8, "8核"), (16, "16核")],
                        |l, v| l.duckdb_threads = v as usize,
                        pal,
                        ts,
                        cx,
                    )),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_limit_choice_row<F>(
        &self,
        id_prefix: &'static str,
        title: &'static str,
        desc: &'static str,
        badge: &str,
        current: u64,
        options: &[(u64, &'static str)],
        setter: F,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement
    where
        F: Fn(&mut RuntimeLimits, u64) + Copy + 'static,
    {
        div()
            .px(px(22.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .px(px(7.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(badge.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child(desc),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(3.0))
                    .rounded_full()
                    .bg(pal.glass_pill)
                    .border_1()
                    .border_color(pal.glass_border)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(options.iter().enumerate().map(|(i, &(val, lbl))| {
                        let on = current == val;
                        div()
                            .id((id_prefix, i))
                            .cursor_pointer()
                            .px(px(10.5))
                            .py(px(4.5))
                            .rounded_full()
                            .bg(if on { pal.accent_soft } else { Hsla::transparent_black() })
                            .border_1()
                            .border_color(if on { pal.accent_border } else { Hsla::transparent_black() })
                            .font_family(mono_font_family())
                            .font_features(tabular_nums())
                            .text_size(px(10.5))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if on { pal.accent } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let mut next = this.snapshot.settings.runtime_limits.clone();
                                setter(&mut next, val);
                                this.apply_action(
                                    WorkbenchAction::UpdateRuntimeLimits(next),
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(lbl)
                    })),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_limit_stepper_row<F>(
        &self,
        id_prefix: &'static str,
        title: &'static str,
        desc: &'static str,
        badge: &str,
        current: u64,
        options: &[(u64, &'static str)],
        step: u64,
        max_val: u64,
        setter: F,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement
    where
        F: Fn(&mut RuntimeLimits, u64) + Copy + 'static,
    {
        div()
            .px(px(22.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .px(px(7.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(badge.to_string()),
                            ),
                    )
                    .child(div().text_size(ts.micro).text_color(pal.ink_muted).child(desc)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(options.iter().enumerate().map(|(i, &(val, lbl))| {
                                let on = current == val;
                                div()
                                    .id((id_prefix, i))
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(4.5))
                                    .rounded_full()
                                    .bg(if on { pal.accent_soft } else { Hsla::transparent_black() })
                                    .border_1()
                                    .border_color(if on { pal.accent_border } else { Hsla::transparent_black() })
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                    .text_color(if on { pal.accent } else { pal.ink_muted })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        let mut next = this.snapshot.settings.runtime_limits.clone();
                                        setter(&mut next, val);
                                        this.apply_action(
                                            WorkbenchAction::UpdateRuntimeLimits(next),
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .child(
                        div()
                            .id((id_prefix, 900usize))
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.accent).text_color(pal.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let mut next = this.snapshot.settings.runtime_limits.clone();
                                let nv = current.saturating_sub(step);
                                setter(&mut next, nv);
                                this.apply_action(
                                    WorkbenchAction::UpdateRuntimeLimits(next),
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("−"),
                    )
                    .child(
                        div()
                            .id((id_prefix, 901usize))
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.accent).text_color(pal.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let mut next = this.snapshot.settings.runtime_limits.clone();
                                let nv = current.saturating_add(step).min(max_val);
                                setter(&mut next, nv);
                                this.apply_action(
                                    WorkbenchAction::UpdateRuntimeLimits(next),
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child("+"),
                    ),
            )
    }

    fn render_k_floor_row(
        &self,
        badge: &str,
        current_k: u32,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .px(px(22.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("分组最少人数下限（k-匿名地板）"),
                            )
                            .child(
                                div()
                                    .px(px(7.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.jade_soft)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.jade_ok)
                                    .child(badge.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child("公网脱敏汇总涉密列时自动隐藏人数不足该值的分组；设为「关闭」可查看任意单人/小分组统计"),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .p(px(3.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children([(0u32, "关闭"), (2, "2人"), (3, "3人"), (5, "5人"), (10, "10人"), (20, "20人")].into_iter().enumerate().map(|(i, (k, lbl))| {
                                let on = (k == 0 && current_k <= 1) || (k > 0 && current_k == k);
                                div()
                                    .id(("lim-kfloor", i))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(4.5))
                                    .rounded_full()
                                    .bg(if on { pal.jade_soft } else { Hsla::transparent_black() })
                                    .border_1()
                                    .border_color(if on { pal.jade_ok } else { Hsla::transparent_black() })
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                    .text_color(if on { pal.jade_ok } else { pal.ink_muted })
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(WorkbenchAction::SetAirlockKFloor(k), "用户", win, cx);
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .child(
                        div()
                            .id("lim-kfloor-dec")
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.jade_ok).text_color(pal.jade_ok))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let nv = if current_k <= 2 { 0 } else { current_k - 1 };
                                this.apply_action(WorkbenchAction::SetAirlockKFloor(nv), "用户", win, cx);
                            }))
                            .child("−"),
                    )
                    .child(
                        div()
                            .id("lim-kfloor-inc")
                            .cursor_pointer()
                            .size(px(26.0))
                            .rounded_full()
                            .bg(pal.glass_pill)
                            .border_1()
                            .border_color(pal.glass_border)
                            .hover(|s| s.border_color(pal.jade_ok).text_color(pal.jade_ok))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(ts.caption)
                            .text_color(pal.ink_secondary)
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let nv = if current_k < 2 { 2 } else { (current_k + 1).min(1000) };
                                this.apply_action(WorkbenchAction::SetAirlockKFloor(nv), "用户", win, cx);
                            }))
                            .child("+"),
                    ),
            )
    }

    fn render_context_table_limit_row(
        &self,
        badge: &str,
        current: usize,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .px(px(22.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child("大模型默认上下文纳入表上限"),
                            )
                            .child(
                                div()
                                    .px(px(7.5))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .font_family(mono_font_family())
                                    .font_features(tabular_nums())
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(badge.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(ts.micro)
                            .text_color(pal.ink_muted)
                            .child("每轮对话自动附带表结构摘要的数据表数量上限；设为「不限」则全部可见表均纳入"),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(3.0))
                    .rounded_full()
                    .bg(pal.glass_pill)
                    .border_1()
                    .border_color(pal.glass_border)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children([(0usize, "不限"), (8, "8表"), (16, "16表"), (32, "32表"), (64, "64表")].into_iter().enumerate().map(|(i, (lim, lbl))| {
                        let on = current == lim;
                        div()
                            .id(("lim-ctx-tbl", i))
                            .cursor_pointer()
                            .px(px(10.5))
                            .py(px(4.5))
                            .rounded_full()
                            .bg(if on { pal.accent_soft } else { Hsla::transparent_black() })
                            .border_1()
                            .border_color(if on { pal.accent_border } else { Hsla::transparent_black() })
                            .font_family(mono_font_family())
                            .text_size(px(10.5))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if on { pal.accent } else { pal.ink_muted })
                            .on_click(cx.listener(move |this, _, win, cx| {
                                let mut next = this.snapshot.settings.llm_config.clone();
                                next.context_table_limit = lim;
                                this.apply_action(
                                    WorkbenchAction::UpdateLlmConfig { config: next, api_key: None },
                                    "用户",
                                    win,
                                    cx,
                                );
                            }))
                            .child(lbl)
                    })),
            )
    }
}

fn fmt_zero_or(v: u64, zero_label: &str, unit: &str) -> String {
    if v == 0 {
        zero_label.to_string()
    } else {
        format!("{}{}", v, unit)
    }
}

fn fmt_mb_or_unlimited(mb: u64, zero_label: &str) -> String {
    if mb == 0 {
        zero_label.to_string()
    } else if mb >= 1024 && mb.is_multiple_of(1024) {
        format!("{} GB", mb / 1024)
    } else {
        format!("{} MB", mb)
    }
}

fn fmt_rows_or_unlimited(rows: u64) -> String {
    if rows == 0 {
        "不限（最多500万）".to_string()
    } else if rows >= 10_000 && rows.is_multiple_of(10_000) {
        format!("{}万行", rows / 10_000)
    } else {
        format!("{}行", rows)
    }
}

fn fmt_chars_or_auto(chars: usize) -> String {
    if chars == 0 {
        "自动分级".to_string()
    } else if chars >= 1_000 && chars.is_multiple_of(1_000) {
        format!("{}K 字符", chars / 1_000)
    } else {
        format!("{} 字符", chars)
    }
}
