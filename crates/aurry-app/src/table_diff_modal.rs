//! 双表极速对账与差异核查工作台（零 SQL · 单遍 FULL OUTER JOIN · 新旧值行内对照 · 一键落盘新表 / 导出 Excel）

use aurry_proto::{
    ExportFormat, FolioTableCard, TableDiffReport, TableDiffStatus, TableRef, WorkbenchAction,
};
use aurry_storage::cn_format::format_cn_rows;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::palette::{InkPalette, TypeScale};
use crate::sheet_cell_actions::quote_sql_ident;
use crate::ui_kit::{mono_font_family, tabular_nums, vec_icon};
use crate::workspace::AurryWorkspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffPickSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DiffStatusFilter {
    #[default]
    All,
    Modified,
    Added,
    Removed,
}

/// 双表对账模态舱状态（挂入 `FolioDomainState`，零新增顶层字段）
#[derive(Default)]
pub(crate) struct TableDiffState {
    pub(crate) open: bool,
    pub(crate) left_table: Option<TableRef>,
    pub(crate) right_table: Option<TableRef>,
    pub(crate) picking_side: Option<DiffPickSide>,
    pub(crate) selected_keys: Vec<String>,
    pub(crate) filter_status: DiffStatusFilter,
    pub(crate) running: bool,
    pub(crate) error_msg: Option<String>,
    pub(crate) report: Option<TableDiffReport>,
}

/// 提取两张表共有列名（保留左表列序，支持全量 `columns` 并优雅降级至 `preview_headers`）
pub(crate) fn compute_common_columns(
    left: &FolioTableCard,
    right: &FolioTableCard,
) -> Vec<String> {
    let l_cols: Vec<&str> = if !left.columns.is_empty() {
        left.columns.iter().map(|c| c.name.as_str()).collect()
    } else {
        left.preview_headers.iter().map(String::as_str).collect()
    };
    let r_set: std::collections::HashSet<&str> = if !right.columns.is_empty() {
        right.columns.iter().map(|c| c.name.as_str()).collect()
    } else {
        right.preview_headers.iter().map(String::as_str).collect()
    };
    l_cols
        .into_iter()
        .filter(|c| r_set.contains(c))
        .map(str::to_string)
        .collect()
}

/// 智能推荐默认关联主键列（优先 ID / 编号 / 编码 / 订单号 / 工号 / 身份证 / 代码，否则取首列）
pub(crate) fn pick_default_diff_keys(common_cols: &[String]) -> Vec<String> {
    if common_cols.is_empty() {
        return Vec::new();
    }
    let score = |name: &str| -> u32 {
        let low = name.to_ascii_lowercase();
        if low == "id" || name == "编号" || name == "主键" || name == "工号" || name == "订单号" {
            return 100;
        }
        if low.ends_with("_id")
            || low.ends_with("id")
            || name.contains("编号")
            || name.contains("单号")
            || name.contains("工号")
            || name.contains("编码")
            || name.contains("身份证")
            || name.contains("证件号")
            || name.contains("流水号")
            || low.contains("uuid")
            || low.contains("code")
        {
            return 80;
        }
        if name == "姓名" || name == "名称" || name.contains("账号") || low == "key" {
            return 50;
        }
        10
    };

    let best = common_cols
        .iter()
        .enumerate()
        .max_by(|(ia, a), (ib, b)| score(a).cmp(&score(b)).then_with(|| ib.cmp(ia)))
        .map(|(_, c)| c.clone());
    best.into_iter().collect()
}

impl AurryWorkspace {
    /// 打开双表极速对账舱（支持从库表批量多选 2 张表、数据表视图或 `⌘P` 命令面板一键直达）
    pub(crate) fn open_table_diff_modal(
        &mut self,
        left_opt: Option<TableRef>,
        right_opt: Option<TableRef>,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.folio_cards.len() < 2 {
            self.show_ephemeral_toast("当前工作区少于 2 张数据表，导入对照表后即可开启双表对账", cx);
            return;
        }
        let left = left_opt
            .or_else(|| self.snapshot.focused_table.clone())
            .or_else(|| self.snapshot.folio_cards.first().map(|c| c.table_ref.clone()));
        let right = right_opt.or_else(|| {
            self.snapshot
                .folio_cards
                .iter()
                .find(|c| Some(&c.table_ref) != left.as_ref())
                .map(|c| c.table_ref.clone())
        });

        self.folio.table_diff.open = true;
        self.folio.table_diff.left_table = left;
        self.folio.table_diff.right_table = right;
        self.folio.table_diff.picking_side = None;
        self.folio.table_diff.filter_status = DiffStatusFilter::All;
        self.folio.table_diff.report = None;
        self.folio.table_diff.error_msg = None;
        self.recompute_default_diff_keys();
        self.run_active_table_diff(cx);
    }

    fn recompute_default_diff_keys(&mut self) {
        let common = self.active_diff_common_columns();
        self.folio.table_diff.selected_keys = pick_default_diff_keys(&common);
    }

    fn active_diff_common_columns(&self) -> Vec<String> {
        let Some(ref l_ref) = self.folio.table_diff.left_table else {
            return Vec::new();
        };
        let Some(ref r_ref) = self.folio.table_diff.right_table else {
            return Vec::new();
        };
        let Some(l_card) = self
            .snapshot
            .folio_cards
            .iter()
            .find(|c| &c.table_ref == l_ref)
        else {
            return Vec::new();
        };
        let Some(r_card) = self
            .snapshot
            .folio_cards
            .iter()
            .find(|c| &c.table_ref == r_ref)
        else {
            return Vec::new();
        };
        compute_common_columns(l_card, r_card)
    }

    /// 在独立只读连接池异步执行双表 FULL OUTER JOIN 对账（零 UI 阻塞、零写锁竞争）
    pub(crate) fn run_active_table_diff(&mut self, cx: &mut Context<Self>) {
        let (Some(left), Some(right)) = (
            self.folio.table_diff.left_table.clone(),
            self.folio.table_diff.right_table.clone(),
        ) else {
            return;
        };
        if left == right {
            self.folio.table_diff.running = false;
            self.folio.table_diff.report = None;
            self.folio.table_diff.error_msg = Some("基准表与对照表相同，请切换另一张对照表".into());
            cx.notify();
            return;
        }
        let common = self.active_diff_common_columns();
        if common.is_empty() {
            self.folio.table_diff.running = false;
            self.folio.table_diff.report = None;
            self.folio.table_diff.error_msg =
                Some("两张表没有同名共有列，无法按主键自动关联对账".into());
            cx.notify();
            return;
        }
        let keys: Vec<String> = self
            .folio
            .table_diff
            .selected_keys
            .iter()
            .filter(|k| common.contains(k))
            .cloned()
            .collect();
        if keys.is_empty() {
            self.folio.table_diff.running = false;
            self.folio.table_diff.report = None;
            self.folio.table_diff.error_msg = Some("请至少勾选 1 个共有列作为关联主键".into());
            cx.notify();
            return;
        }
        let compare_cols: Vec<String> = common
            .into_iter()
            .filter(|c| !keys.contains(c))
            .take(18)
            .collect();

        self.folio.table_diff.running = true;
        self.folio.table_diff.error_msg = None;
        cx.notify();

        let kernel = self.kernel.clone();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let res = bg
                .spawn(async move {
                    kernel.run_table_diff_independent(&left, &right, &keys, &compare_cols, 200)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.folio.table_diff.running = false;
                match res {
                    Ok(rep) => {
                        this.folio.table_diff.report = Some(rep);
                        this.folio.table_diff.error_msg = None;
                    }
                    Err(e) => {
                        this.folio.table_diff.report = None;
                        this.folio.table_diff.error_msg = Some(format!("对账失败：{}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 渲染企业级双表极速对账与差异核查全屏玻璃舱
    pub(crate) fn render_table_diff_modal(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let td = &self.folio.table_diff;
        let left_name = td
            .left_table
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "选择基准表".into());
        let right_name = td
            .right_table
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "选择对照表".into());
        let common_cols = self.active_diff_common_columns();
        let picking_side = td.picking_side;
        let report_opt = td.report.clone();
        let flt = td.filter_status;

        div()
            .id("table-diff-scrim")
            .absolute()
            .inset_0()
            .bg(pal.scrim())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.folio.table_diff.open = false;
                    this.folio.table_diff.picking_side = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("table-diff-card")
                    .occlude()
                    .w(px(960.0))
                    .h(px(640.0))
                    .rounded(px(14.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // 1. 顶栏：标题 + 左基准表 ⇄ 对调 ⇄ 右对照表 + 关闭
                    .child(
                        div()
                            .h(px(50.0))
                            .px(px(16.0))
                            .bg(pal.surface_subtle)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(IconName::GitCompareArrows, 15.5, pal.accent))
                                    .child(
                                        div()
                                            .text_size(ts.title_md)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_primary)
                                            .child("双表极速对账"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.0))
                                    // 基准表选择器
                                    .child(
                                        div()
                                            .id("diff-pick-left")
                                            .cursor_pointer()
                                            .max_w(px(250.0))
                                            .h(px(30.0))
                                            .px(px(10.0))
                                            .rounded(px(7.5))
                                            .bg(if picking_side == Some(DiffPickSide::Left) {
                                                pal.accent_soft
                                            } else {
                                                pal.surface
                                            })
                                            .border_1()
                                            .border_color(if picking_side == Some(DiffPickSide::Left) {
                                                pal.accent
                                            } else {
                                                pal.border_strong
                                            })
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.folio.table_diff.picking_side =
                                                    if this.folio.table_diff.picking_side
                                                        == Some(DiffPickSide::Left)
                                                    {
                                                        None
                                                    } else {
                                                        Some(DiffPickSide::Left)
                                                    };
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(4.5))
                                                    .py(px(0.5))
                                                    .rounded(px(4.0))
                                                    .bg(pal.surface_subtle)
                                                    .text_size(px(9.5))
                                                    .text_color(pal.ink_muted)
                                                    .child("基准"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(left_name),
                                            )
                                            .child(vec_icon(
                                                IconName::ChevronDown,
                                                11.0,
                                                pal.ink_muted,
                                            )),
                                    )
                                    // 一键左右对调
                                    .child(
                                        div()
                                            .id("diff-swap-sides")
                                            .cursor_pointer()
                                            .size(px(28.0))
                                            .rounded(px(7.0))
                                            .bg(pal.surface)
                                            .border_1()
                                            .border_color(pal.border)
                                            .hover(|s| {
                                                s.bg(pal.accent_soft)
                                                    .border_color(pal.accent_border)
                                            })
                                            .tooltip(|w, cx| {
                                                Tooltip::new("对调基准表与对照表").build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                std::mem::swap(
                                                    &mut this.folio.table_diff.left_table,
                                                    &mut this.folio.table_diff.right_table,
                                                );
                                                this.folio.table_diff.picking_side = None;
                                                this.run_active_table_diff(cx);
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(vec_icon(
                                                IconName::ArrowUpDown,
                                                12.0,
                                                pal.accent,
                                            )),
                                    )
                                    // 对照表选择器
                                    .child(
                                        div()
                                            .id("diff-pick-right")
                                            .cursor_pointer()
                                            .max_w(px(250.0))
                                            .h(px(30.0))
                                            .px(px(10.0))
                                            .rounded(px(7.5))
                                            .bg(if picking_side == Some(DiffPickSide::Right) {
                                                pal.accent_soft
                                            } else {
                                                pal.surface
                                            })
                                            .border_1()
                                            .border_color(
                                                if picking_side == Some(DiffPickSide::Right) {
                                                    pal.accent
                                                } else {
                                                    pal.border_strong
                                                },
                                            )
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.folio.table_diff.picking_side =
                                                    if this.folio.table_diff.picking_side
                                                        == Some(DiffPickSide::Right)
                                                    {
                                                        None
                                                    } else {
                                                        Some(DiffPickSide::Right)
                                                    };
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(4.5))
                                                    .py(px(0.5))
                                                    .rounded(px(4.0))
                                                    .bg(pal.jade_soft)
                                                    .text_size(px(9.5))
                                                    .text_color(pal.jade_ok)
                                                    .child("对照"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(ts.caption)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.ink_primary)
                                                    .child(right_name),
                                            )
                                            .child(vec_icon(
                                                IconName::ChevronDown,
                                                11.0,
                                                pal.ink_muted,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id("diff-close-btn")
                                    .cursor_pointer()
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|w, cx| Tooltip::new("关闭 (ESC)").build(w, cx))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.folio.table_diff.open = false;
                                        this.folio.table_diff.picking_side = None;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 14.0, pal.ink_muted)),
                            ),
                    )
                    // 1b. 内联选表抽屉（仅在点击左/右表选择器时展开）
                    .when_some(picking_side, |el, side| {
                        let cur_sel = match side {
                            DiffPickSide::Left => td.left_table.as_ref(),
                            DiffPickSide::Right => td.right_table.as_ref(),
                        };
                        el.child(
                            div()
                                .w_full()
                                .px(px(16.0))
                                .py(px(8.0))
                                .bg(pal.surface)
                                .border_b_1()
                                .border_color(pal.border)
                                .flex_shrink_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_muted)
                                        .child(match side {
                                            DiffPickSide::Left => "选择基准表：",
                                            DiffPickSide::Right => "选择对照表：",
                                        }),
                                )
                                .children(self.snapshot.folio_cards.iter().enumerate().map(
                                    |(i, card)| {
                                        let active = cur_sel == Some(&card.table_ref);
                                        let tref = card.table_ref.clone();
                                        div()
                                            .id(("diff-tbl-opt", i))
                                            .cursor_pointer()
                                            .px(px(8.5))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(if active {
                                                pal.accent_soft
                                            } else {
                                                pal.surface_subtle
                                            })
                                            .border_1()
                                            .border_color(if active {
                                                pal.accent
                                            } else {
                                                pal.border
                                            })
                                            .hover(|s| s.border_color(pal.accent_border))
                                            .text_size(ts.micro)
                                            .text_color(if active {
                                                pal.accent
                                            } else {
                                                pal.ink_primary
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                match side {
                                                    DiffPickSide::Left => {
                                                        this.folio.table_diff.left_table =
                                                            Some(tref.clone());
                                                    }
                                                    DiffPickSide::Right => {
                                                        this.folio.table_diff.right_table =
                                                            Some(tref.clone());
                                                    }
                                                }
                                                this.folio.table_diff.picking_side = None;
                                                this.recompute_default_diff_keys();
                                                this.run_active_table_diff(cx);
                                            }))
                                            .child(card.table_ref.name.clone())
                                    },
                                )),
                        )
                    })
                    // 2. 关联主键选择器轨（支持一键增删复合主键并即时重算）
                    .child(
                        div()
                            .w_full()
                            .px(px(16.0))
                            .py(px(9.0))
                            .bg(pal.surface)
                            .border_b_1()
                            .border_color(pal.hairline)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(5.5))
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_muted)
                                            .child("关联主键："),
                                    )
                                    .when(common_cols.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_size(ts.micro)
                                                .text_color(pal.cinnabar_danger)
                                                .child("无共有同名列"),
                                        )
                                    })
                                    .children(common_cols.iter().take(12).enumerate().map(
                                        |(i, col_name)| {
                                            let is_key = td.selected_keys.contains(col_name);
                                            let cname = col_name.clone();
                                            div()
                                                .id(("diff-key-chip", i))
                                                .cursor_pointer()
                                                .px(px(7.5))
                                                .py(px(2.5))
                                                .rounded(px(5.5))
                                                .bg(if is_key {
                                                    pal.accent
                                                } else {
                                                    pal.surface_subtle
                                                })
                                                .border_1()
                                                .border_color(if is_key {
                                                    pal.accent
                                                } else {
                                                    pal.border
                                                })
                                                .hover(|s| {
                                                    if is_key {
                                                        s.opacity(0.9)
                                                    } else {
                                                        s.border_color(pal.accent_border)
                                                    }
                                                })
                                                .text_size(px(10.5))
                                                .font_weight(if is_key {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_key {
                                                    pal.accent_fg
                                                } else {
                                                    pal.ink_secondary
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let ks = &mut this.folio.table_diff.selected_keys;
                                                    if let Some(p) =
                                                        ks.iter().position(|x| x == &cname)
                                                    {
                                                        if ks.len() > 1 {
                                                            ks.remove(p);
                                                        }
                                                    } else {
                                                        ks.push(cname.clone());
                                                    }
                                                    this.run_active_table_diff(cx);
                                                }))
                                                .child(col_name.clone())
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id("diff-rerun-btn")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(26.0))
                                    .px(px(10.0))
                                    .rounded(px(6.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(ts.micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_active_table_diff(cx);
                                    }))
                                    .child(vec_icon(IconName::RotateCcw, 11.0, pal.accent))
                                    .child("重新对账"),
                            ),
                    )
                    // 3. 主体区域：加载中 / 错误态 / 汇总卡片 + 差异过滤 + 差异矩阵表
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(if td.running {
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(IconName::GitCompareArrows, 22.0, pal.accent))
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .text_color(pal.ink_muted)
                                            .child("DuckDB 正在单遍全连接核查两表差异…"),
                                    )
                                    .into_any_element()
                            } else if let Some(ref err) = td.error_msg {
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.0))
                                    .child(vec_icon(
                                        IconName::TriangleAlert,
                                        22.0,
                                        pal.cinnabar_danger,
                                    ))
                                    .child(
                                        div()
                                            .text_size(ts.body)
                                            .text_color(pal.cinnabar_danger)
                                            .child(err.clone()),
                                    )
                                    .into_any_element()
                            } else if let Some(rep) = report_opt {
                                self.render_table_diff_report_body(rep, flt, pal, ts, cx)
                                    .into_any_element()
                            } else {
                                div().flex_1().into_any_element()
                            }),
                    ),
            )
    }

    fn render_table_diff_report_body(
        &self,
        rep: TableDiffReport,
        flt: DiffStatusFilter,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let total_diff = rep.modified_count + rep.added_count + rep.removed_count;
        let filtered_rows: Vec<_> = rep
            .sample_rows
            .iter()
            .filter(|r| match flt {
                DiffStatusFilter::All => true,
                DiffStatusFilter::Modified => r.status == TableDiffStatus::Modified,
                DiffStatusFilter::Added => r.status == TableDiffStatus::Added,
                DiffStatusFilter::Removed => r.status == TableDiffStatus::Removed,
            })
            .cloned()
            .collect();

        let mat_sql = rep.materialize_sql.clone();
        let mat_name = format!("对账差异_{}_vs_{}", rep.left_table.name, rep.right_table.name);
        let exp_sql = rep.materialize_sql.clone();
        let exp_stem = mat_name.clone();

        let shown_keys: Vec<String> = rep.key_columns.clone();
        let shown_cmp: Vec<String> = rep.compare_columns.iter().take(10).cloned().collect();
        let cmp_count = shown_cmp.len();

        let filter_pills = [
            (DiffStatusFilter::All, format!("全部差异 ({})", total_diff)),
            (
                DiffStatusFilter::Modified,
                format!("修改 ({})", rep.modified_count),
            ),
            (
                DiffStatusFilter::Added,
                format!("新增 ({})", rep.added_count),
            ),
            (
                DiffStatusFilter::Removed,
                format!("删除 ({})", rep.removed_count),
            ),
        ];

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            // 汇总 KPI 四联卡
            .child(
                div()
                    .px(px(16.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(Self::render_diff_kpi_box(
                        "字段变更（修改）",
                        rep.modified_count,
                        pal.accent,
                        pal,
                        ts,
                    ))
                    .child(Self::render_diff_kpi_box(
                        "仅对照表（新增）",
                        rep.added_count,
                        pal.jade_ok,
                        pal,
                        ts,
                    ))
                    .child(Self::render_diff_kpi_box(
                        "仅基准表（删除）",
                        rep.removed_count,
                        pal.cinnabar_danger,
                        pal,
                        ts,
                    ))
                    .child(Self::render_diff_kpi_box(
                        "完全一致",
                        rep.unchanged_count,
                        pal.ink_muted,
                        pal,
                        ts,
                    )),
            )
            // 分类筛选胶囊 + 落盘新表 / 导出 Excel 按钮
            .child(
                div()
                    .px(px(16.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .bg(pal.surface_subtle)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .children(filter_pills.into_iter().enumerate().map(|(i, (f, lbl))| {
                                let active = flt == f;
                                div()
                                    .id(("diff-flt-tab", i))
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.5))
                                    .rounded(px(6.0))
                                    .bg(if active {
                                        pal.accent_soft
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if active {
                                        pal.accent_border
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .font_features(tabular_nums())
                                    .text_size(ts.micro)
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active { pal.accent } else { pal.ink_muted })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.folio.table_diff.filter_status = f;
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_faint)
                                    .child(format!(
                                        "{} ⇄ {} · {}ms",
                                        format_cn_rows(rep.left_total_rows),
                                        format_cn_rows(rep.right_total_rows),
                                        rep.elapsed_ms
                                    )),
                            )
                            .when(total_diff > 0, |d| {
                                d.child(
                                    div()
                                        .id("diff-materialize-btn")
                                        .cursor_pointer()
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(6.5))
                                        .bg(pal.accent)
                                        .hover(|s| s.opacity(0.92))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.5))
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_fg)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            let ddl = format!(
                                                "CREATE OR REPLACE TABLE {} AS\n(\n{}\n);",
                                                quote_sql_ident(&mat_name),
                                                mat_sql
                                            );
                                            this.folio.table_diff.open = false;
                                            this.apply_action(
                                                WorkbenchAction::ExecuteSheetSql {
                                                    sql: ddl,
                                                    summary_tag: Some("落盘对账差异表".into()),
                                                },
                                                "用户",
                                                win,
                                                cx,
                                            );
                                            this.show_ephemeral_toast(
                                                format!("已生成差异表「{}」", mat_name),
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(
                                            IconName::TableProperties,
                                            11.0,
                                            pal.accent_fg,
                                        ))
                                        .child("存为差异表"),
                                )
                                .child(
                                    div()
                                        .id("diff-export-xlsx-btn")
                                        .cursor_pointer()
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(6.5))
                                        .bg(pal.jade_soft)
                                        .border_1()
                                        .border_color(pal.jade_ok.opacity(0.45))
                                        .hover(|s| s.opacity(0.9))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.5))
                                        .text_size(ts.micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.jade_ok)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.pick_and_export_query(
                                                exp_sql.clone(),
                                                exp_stem.clone(),
                                                ExportFormat::Xlsx,
                                                false,
                                                win,
                                                cx,
                                            );
                                        }))
                                        .child(vec_icon(
                                            IconName::FileSpreadsheet,
                                            11.0,
                                            pal.jade_ok,
                                        ))
                                        .child("导出 Excel"),
                                )
                            }),
                    ),
            )
            // 差异明细表
            .child(if total_diff == 0 {
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .child(vec_icon(IconName::Check, 24.0, pal.jade_ok))
                    .child(
                        div()
                            .text_size(ts.body)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.jade_ok)
                            .child(format!(
                                "两张表在全部对比字段上 100% 完全一致（共 {} 行）",
                                format_cn_rows(rep.unchanged_count)
                            )),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("diff-grid-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .flex()
                            .flex_col()
                            // 表头行
                            .child(
                                div()
                                    .h(px(30.0))
                                    .w_full()
                                    .bg(pal.surface_subtle)
                                    .border_b_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(62.0))
                                            .flex_shrink_0()
                                            .px(px(8.0))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_muted)
                                            .child("状态"),
                                    )
                                    .children(shown_keys.iter().map(|k| {
                                        div()
                                            .w(px(124.0))
                                            .flex_shrink_0()
                                            .px(px(8.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent)
                                            .child(format!("🔑 {}", k))
                                    }))
                                    .children(shown_cmp.iter().map(|c| {
                                        div()
                                            .flex_1()
                                            .min_w(px(110.0))
                                            .px(px(8.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_secondary)
                                            .child(c.clone())
                                    })),
                            )
                            // 数据差异行
                            .children(filtered_rows.into_iter().enumerate().map(|(ri, row)| {
                                let (st_lbl, st_fg, st_bg) = match row.status {
                                    TableDiffStatus::Modified => {
                                        ("修改", pal.accent, pal.accent_soft)
                                    }
                                    TableDiffStatus::Added => ("新增", pal.jade_ok, pal.jade_soft),
                                    TableDiffStatus::Removed => {
                                        ("删除", pal.cinnabar_danger, pal.cinnabar_soft)
                                    }
                                };
                                div()
                                    .min_h(px(30.0))
                                    .w_full()
                                    .bg(if ri % 2 == 1 {
                                        pal.surface_subtle
                                    } else {
                                        pal.surface
                                    })
                                    .border_b_1()
                                    .border_color(pal.hairline)
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(62.0))
                                            .flex_shrink_0()
                                            .px(px(8.0))
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .rounded(px(4.5))
                                                    .bg(st_bg)
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(st_fg)
                                                    .child(st_lbl),
                                            ),
                                    )
                                    .children(row.key_values.into_iter().map(|kv| {
                                        div()
                                            .w(px(124.0))
                                            .flex_shrink_0()
                                            .px(px(8.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .font_family(mono_font_family())
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.ink_primary)
                                            .child(kv.unwrap_or_else(|| "NULL".into()))
                                    }))
                                    .children(row.cells.into_iter().take(cmp_count).map(|cell| {
                                        let old_s =
                                            cell.old_val.unwrap_or_else(|| "空".to_string());
                                        let new_s =
                                            cell.new_val.unwrap_or_else(|| "空".to_string());
                                        div()
                                            .flex_1()
                                            .min_w(px(110.0))
                                            .px(px(8.0))
                                            .py(px(4.0))
                                            .when(
                                                row.status == TableDiffStatus::Modified
                                                    && cell.changed,
                                                |d| d.bg(pal.amber_soft),
                                            )
                                            .overflow_hidden()
                                            .child(match row.status {
                                                TableDiffStatus::Added => div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.jade_ok)
                                                    .child(new_s)
                                                    .into_any_element(),
                                                TableDiffStatus::Removed => div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.cinnabar_danger)
                                                    .child(old_s)
                                                    .into_any_element(),
                                                TableDiffStatus::Modified if cell.changed => div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(px(10.5))
                                                            .text_color(pal.ink_muted)
                                                            .child(old_s),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(px(10.0))
                                                            .text_color(pal.amber_warn)
                                                            .child("→"),
                                                    )
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(new_s),
                                                    )
                                                    .into_any_element(),
                                                TableDiffStatus::Modified => div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(10.5))
                                                    .text_color(pal.ink_faint)
                                                    .child(old_s)
                                                    .into_any_element(),
                                            })
                                    }))
                            })),
                    )
                    .when(total_diff as usize > rep.sample_limit, |d| {
                        d.child(
                            div()
                                .px(px(16.0))
                                .py(px(6.0))
                                .bg(pal.surface_subtle)
                                .border_t_1()
                                .border_color(pal.hairline)
                                .text_size(px(10.5))
                                .text_color(pal.ink_muted)
                                .child(format!(
                                    "当前窗口预览前 {} 条差异（总差异 {} 条），点击「存为差异表」或「导出 Excel」获取 100% 全量差异明细",
                                    rep.sample_limit, total_diff
                                )),
                        )
                    })
                    .into_any_element()
            })
    }

    fn render_diff_kpi_box(
        label: &'static str,
        value: u64,
        tint: Hsla,
        pal: InkPalette,
        ts: TypeScale,
    ) -> Div {
        div()
            .flex_1()
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(ts.micro)
                    .text_color(pal.ink_muted)
                    .child(label),
            )
            .child(
                div()
                    .font_family(mono_font_family())
                    .font_features(tabular_nums())
                    .text_size(ts.title_md)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tint)
                    .child(format_cn_rows(value)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::pick_default_diff_keys;

    #[test]
    fn default_diff_key_picker_prioritizes_business_id_columns() {
        let cols = vec![
            "部门".to_string(),
            "姓名".to_string(),
            "员工工号".to_string(),
            "实发工资".to_string(),
        ];
        assert_eq!(pick_default_diff_keys(&cols), vec!["员工工号".to_string()]);

        let generic = vec!["类别".to_string(), "数值".to_string()];
        assert_eq!(pick_default_diff_keys(&generic), vec!["类别".to_string()]);
    }
}
