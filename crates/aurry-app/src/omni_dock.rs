use aurry_agent::compute_contextual_chips;
use aurry_proto::{CompletionKind, SchemaCompletionItem, SecurityPosture, SpatialStage, WorkbenchAction};
use aurry_storage::cn_format::{format_warm_time, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::{AgentRightTab, TraceStatus, render_editorial_markdown};

use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{
    mono_font_family, resolve_editor_font_family, security_posture_visual, tabular_nums, vec_icon,
};
use crate::workspace::AurryWorkspace;

/// `@` 候选条目（由唯一真源计算，键盘导航与鼠标点击 100% 一致）
#[derive(Clone)]
struct OmniAtCandidate {
    item: SchemaCompletionItem,
    is_focused_scope: bool,
    replacement: String,
    badge_hint: String,
}

/// 智能对话框实时补全浮窗状态（唯一真源：同时驱动键盘拦截与浮窗渲染）
#[derive(Clone)]
enum OmniPopupState {
    At {
        anchor_byte: usize,
        cursor_byte: usize,
        query: String,
        popup_key: String,
        items: Vec<OmniAtCandidate>,
    },
    Slash {
        anchor_byte: usize,
        query: String,
        popup_key: String,
        /// `(trigger, desc, badge_kind: 0=内置, 1=AI口令, 2=JS配方)`
        items: Vec<(String, String, u8)>,
    },
}

impl OmniPopupState {
    fn len(&self) -> usize {
        match self {
            Self::At { items, .. } => items.len(),
            Self::Slash { items, .. } => items.len(),
        }
    }

    fn anchor_byte(&self) -> usize {
        match self {
            Self::At { anchor_byte, .. } | Self::Slash { anchor_byte, .. } => *anchor_byte,
        }
    }

    fn popup_key(&self) -> &str {
        match self {
            Self::At { popup_key, .. } | Self::Slash { popup_key, .. } => popup_key,
        }
    }
}

/// 保证任意字节下标落在合法 UTF-8 字符边界上
#[inline]
fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 从当前光标位置向前回溯查找合法的 `@` 触发锚点（过滤邮箱如 `a@b.com`，不扫描光标后文）
fn find_active_at_mention(raw: &str, cursor_byte: usize) -> Option<(usize, String)> {
    let caret = floor_char_boundary(raw, cursor_byte);
    let before = &raw[..caret];
    for (byte_idx, ch) in before.char_indices().rev() {
        if ch.is_whitespace() {
            return None;
        }
        if ch == '@' {
            let prev_char = before[..byte_idx].chars().next_back();
            let valid_boundary = match prev_char {
                None => true,
                Some(c) => {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':' | '=' | '+' | '-'
                                | '*' | '/' | '"' | '\'' | '，' | '。' | '、' | '：' | '（' | '「'
                        )
                }
            };
            if valid_boundary {
                return Some((byte_idx, before[byte_idx + 1..].to_string()));
            }
            return None;
        }
    }
    None
}

impl AurryWorkspace {
    /// 全空间统一右上角：精工药丸形态「偏好设置」按键（内置安全护栏状态指示点与悬停中文提示）
    pub(crate) fn render_top_utility_cluster(
        &self,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, sec_dot_color) =
            security_posture_visual(self.snapshot.settings.security_posture, pal);
        let in_control = self.snapshot.stage == SpatialStage::Control;

        let active_op = self
            .tasks.active_heavy_op
            .as_ref()
            .map(|op| {
                let secs = op.started_at.elapsed().as_secs_f32();
                let dur = if secs < 10.0 {
                    format!("{:.1}s", secs)
                } else {
                    format!("{:.0}s", secs)
                };
                (op.label.clone(), dur)
            })
            .or_else(|| {
                if self.kernel.has_pending_write_jobs() {
                    Some(("DuckDB 引擎计算中…".to_string(), String::new()))
                } else {
                    None
                }
            });

        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .when_some(active_op, |el, (label, dur)| {
                el.child(
                    div()
                        .id("active-heavy-op-pill")
                        .h(px(26.0))
                        .pl(px(10.0))
                        .pr(px(5.0))
                        .rounded_full()
                        .bg(pal.dock_pill())
                        .border_1()
                        .border_color(pal.accent_border)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().size(px(6.5)).rounded_full().bg(pal.accent))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child(label),
                        )
                        .when(!dur.is_empty(), |el| {
                            el.child(
                                div()
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(pal.ink_muted)
                                    .child(dur),
                            )
                        })
                        .child(
                            div()
                                .id("cancel-heavy-op-btn")
                                .cursor_pointer()
                                .h(px(18.0))
                                .px(px(7.0))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger)
                                        .text_color(pal.cinnabar_fg)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.cinnabar_danger)
                                .tooltip(|window, cx| {
                                    Tooltip::new("立即物理中断正在执行的 DuckDB 计算/导出任务")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_heavy_op(cx);
                                }))
                                .child("停止"),
                        ),
                )
            })
            .child(
                div()
                    .id("top-prefs-icon-btn")
                    .cursor_pointer()
                    .h(px(26.0))
                    .px(px(12.0))
                    .rounded_full()
                    .border_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(in_control, |d| {
                        d.bg(pal.accent)
                            .border_color(pal.accent)
                            .shadow(pal.hud_glow_shadow(false))
                    })
                    .when(!in_control, |d| {
                        d.bg(pal.dock_button())
                        .border_color(pal.border_strong)
                        .hover(|s| {
                            s.bg(pal.dock_button_hover())
                            .border_color(pal.accent_border)
                        })
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .tooltip(|window, cx| Tooltip::new("偏好设置 (⌘,)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_preferences_stage(window, cx);
                    }))
                    .child(vec_icon(
                        IconName::SlidersHorizontal,
                        13.0,
                        if in_control {
                            pal.accent_fg
                        } else {
                            pal.ink_primary
                        },
                    ))
                    // 药丸内侧 5px 安全护栏状态微光点
                    .child(
                        div()
                            .size(px(5.0))
                            .rounded_full()
                            .bg(if in_control {
                                pal.accent_fg
                            } else {
                                sec_dot_color
                            }),
                    ),
            )
    }

    /// 唯一真源：基于当前文本与光标位置计算 `@` / `/` 补全浮窗状态（键盘拦截与浮窗渲染共享）
    fn compute_omni_popup_state(&self, cx: &App) -> Option<OmniPopupState> {
        let st = self.omni_input.read(cx);
        let raw_val = st.value().to_string();
        let cursor_byte = floor_char_boundary(&raw_val, st.cursor());

        // 1. 优先识别光标前的 `@` 引用（支持在句子任意位置插值，过滤邮箱）
        if let Some((at_pos, q_str)) = find_active_at_mention(&raw_val, cursor_byte) {
            if self.agent.omni_popup_dismissed_anchor == Some(at_pos) {
                return None;
            }
            let prefix_lower = raw_val[..at_pos].to_ascii_lowercase();
            let is_sql_mode = ["select ", "update ", "delete ", "from ", "where ", "join "]
                .iter()
                .any(|kw| prefix_lower.contains(kw));
            let focused_name = self
                .snapshot
                .focused_table
                .as_ref()
                .map(|t| t.name.as_str());
            let q_trim = q_str.trim();
            let q_lower = q_trim.to_ascii_lowercase();

            // 评分排序：当前表本身(0) > 当前表的列(1) > 其他表(2) > 其他表的列(3) > 分区(4)；精确/前缀匹配优先
            let mut scored: Vec<((u8, u8, usize), OmniAtCandidate)> = Vec::new();
            for (orig_idx, item) in self.snapshot.completions.iter().enumerate() {
                let matched = q_trim.is_empty()
                    || matches_pinyin_query(
                        &item.display_name,
                        &item.pinyin_initials,
                        &item.pinyin_full,
                        q_trim,
                    )
                    || item.context_hint.to_ascii_lowercase().contains(&q_lower);
                if !matched {
                    continue;
                }

                let is_focused_table = item.kind == CompletionKind::Table
                    && focused_name.is_some_and(|fnm| fnm == item.display_name);
                let is_focused_col = item.kind == CompletionKind::Column
                    && focused_name.is_some_and(|fnm| {
                        item.context_hint
                            .split('·')
                            .next()
                            .map(|s| s.trim())
                            == Some(fnm)
                    });

                let group_rank = match item.kind {
                    CompletionKind::Table if is_focused_table => 0,
                    CompletionKind::Column if is_focused_col => 1,
                    CompletionKind::Table => 2,
                    CompletionKind::Column => 3,
                    CompletionKind::Schema => 4,
                };
                let match_rank = if q_trim.is_empty()
                    || item.display_name.eq_ignore_ascii_case(q_trim)
                    || item.pinyin_initials.eq_ignore_ascii_case(q_trim)
                {
                    0
                } else if item.display_name.to_ascii_lowercase().starts_with(&q_lower)
                    || item.pinyin_initials.to_ascii_lowercase().starts_with(&q_lower)
                    || item.pinyin_full.to_ascii_lowercase().starts_with(&q_lower)
                {
                    1
                } else {
                    2
                };

                let parent_tbl = item
                    .context_hint
                    .split('·')
                    .next()
                    .map(|s| s.trim())
                    .unwrap_or("");
                let replacement = if is_sql_mode {
                    item.insert_sql.clone()
                } else if item.kind == CompletionKind::Column
                    && !is_focused_col
                    && !parent_tbl.is_empty()
                {
                    format!("@{}.{}", parent_tbl, item.display_name)
                } else {
                    format!("@{}", item.display_name)
                };

                let badge_hint = if is_focused_table {
                    format!("当前表 · {}", item.context_hint)
                } else if is_focused_col {
                    format!("当前表列 · {}", item.context_hint)
                } else {
                    item.context_hint.clone()
                };

                scored.push((
                    (group_rank, match_rank, orig_idx),
                    OmniAtCandidate {
                        item: item.clone(),
                        is_focused_scope: is_focused_table || is_focused_col,
                        replacement,
                        badge_hint,
                    },
                ));
            }
            scored.sort_by_key(|(k, _)| *k);
            let items: Vec<OmniAtCandidate> =
                scored.into_iter().take(12).map(|(_, cand)| cand).collect();
            let popup_key = format!("at:{}:{}", at_pos, q_str);
            return Some(OmniPopupState::At {
                anchor_byte: at_pos,
                cursor_byte,
                query: q_str,
                popup_key,
                items,
            });
        }

        // 2. 识别行首 `/` 快捷指令与 0 Token JS 配方
        if raw_val.starts_with('/') && cursor_byte > 0 {
            let head = &raw_val[..cursor_byte];
            if !head.contains(char::is_whitespace)
                && self.agent.omni_popup_dismissed_anchor != Some(0)
            {
                let q_str = head[1..].to_lowercase();
                let mut entries: Vec<(String, String, u8)> = self
                    .snapshot
                    .procedural_skills
                    .iter()
                    .map(|s| {
                        let is_recipe = s.kind == aurry_proto::SkillKind::PythonRecipe;
                        let preview = if is_recipe {
                            s.description.clone()
                        } else {
                            s.prompt_template.clone()
                        };
                        (s.trigger.clone(), preview, if is_recipe { 2 } else { 1 })
                    })
                    .collect();
                entries.extend([
                    ("/import".to_string(), "打开本地表格或文件夹导入".to_string(), 0),
                    ("/paste".to_string(), "从剪贴板直接粘贴导入表格".to_string(), 0),
                    ("/demo".to_string(), "载入中文示例数据集".to_string(), 0),
                    ("/dark".to_string(), "切换至深空黑曜主题".to_string(), 0),
                    ("/light".to_string(), "切换至极地钛白主题".to_string(), 0),
                ]);
                let items: Vec<_> = entries
                    .into_iter()
                    .filter(|(trig, desc, _)| {
                        q_str.is_empty()
                            || trig.to_lowercase().contains(&q_str)
                            || desc.to_lowercase().contains(&q_str)
                    })
                    .take(10)
                    .collect();
                if !items.is_empty() {
                    let popup_key = format!("sl:{}", q_str);
                    return Some(OmniPopupState::Slash {
                        anchor_byte: 0,
                        query: q_str,
                        popup_key,
                        items,
                    });
                }
            }
        }

        None
    }

    /// 精确就地替换 `@query` 为目标引用：完整保留光标后文字、保留 ⌘Z 撤销栈、光标精准停在引用尾部！
    fn accept_omni_at_candidate(
        &mut self,
        anchor_byte: usize,
        cursor_byte: usize,
        replacement: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent.omni_popup_selected_idx = 0;
        self.agent.omni_popup_dismissed_anchor = None;
        self.omni_input.update(cx, |st, cx| {
            let text = st.value().to_string();
            let start = floor_char_boundary(&text, anchor_byte);
            let end = floor_char_boundary(&text, cursor_byte).max(start);
            let tail_has_ws = text[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace());
            let inserted = if tail_has_ws {
                replacement
            } else {
                format!("{} ", replacement)
            };
            st.set_selected_range(start..end, cx);
            st.replace(inserted, window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// 在智能对话框捕获阶段处理 `@` / `/` 浮窗的 `↑↓` / `Tab` / `Enter` / `Esc` 与运行中 `Esc` 秒级制止
    fn handle_omni_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        if let Some(popup) = self.compute_omni_popup_state(cx) {
            // 若查询词已变化，先对齐高亮索引到 0
            if self.agent.omni_popup_last_key != popup.popup_key() {
                self.agent.omni_popup_last_key = popup.popup_key().to_string();
                self.agent.omni_popup_selected_idx = 0;
            }
            let count = popup.len();
            match key {
                "down" if count > 0 => {
                    self.agent.omni_popup_selected_idx =
                        (self.agent.omni_popup_selected_idx + 1) % count;
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                "up" if count > 0 => {
                    self.agent.omni_popup_selected_idx = if self.agent.omni_popup_selected_idx == 0
                    {
                        count - 1
                    } else {
                        self.agent.omni_popup_selected_idx - 1
                    };
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                "tab" | "enter" if !ev.keystroke.modifiers.shift => {
                    self.agent.omni_enter_consumed_by_popup = true;
                    match popup {
                        OmniPopupState::At {
                            anchor_byte,
                            cursor_byte,
                            items,
                            ..
                        } => {
                            if let Some(cand) = items.get(
                                self.agent
                                    .omni_popup_selected_idx
                                    .min(items.len().saturating_sub(1)),
                            ) {
                                self.accept_omni_at_candidate(
                                    anchor_byte,
                                    cursor_byte,
                                    cand.replacement.clone(),
                                    window,
                                    cx,
                                );
                            } else {
                                // 无匹配项时按 Enter/Tab 仅关闭浮窗，绝不把残缺 `@xxx` 误发给 AI！
                                self.agent.omni_popup_dismissed_anchor = Some(anchor_byte);
                                cx.notify();
                            }
                        }
                        OmniPopupState::Slash { items, .. } => {
                            if let Some((trig, _, _)) = items.get(
                                self.agent
                                    .omni_popup_selected_idx
                                    .min(items.len().saturating_sub(1)),
                            ) {
                                let trig_run = trig.clone();
                                self.agent.omni_popup_selected_idx = 0;
                                self.agent.omni_popup_dismissed_anchor = None;
                                self.omni_input.update(cx, |st, cx| {
                                    st.set_value("", window, cx);
                                });
                                self.handle_omni_submit(&trig_run, window, cx);
                            }
                        }
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                }
                "escape" => {
                    self.agent.omni_popup_dismissed_anchor = Some(popup.anchor_byte());
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
                _ => {}
            }
        } else if key == "escape" && self.is_active_session_running() {
            self.stop_active_agent_stream(cx);
            cx.stop_propagation();
            window.prevent_default();
        }
    }

    /// 永驻单行/多行悬浮智能对话框（内置当前焦点锚点 + 毫秒级「制止」按钮 + 完整键盘导航 `@`/`/` 浮窗）
    pub(crate) fn render_floating_agent_hud(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let raw_val = self.omni_input.read(cx).value().to_string();
        let is_multiline = raw_val.contains('\n') || raw_val.chars().count() > 54;
        let has_input = !raw_val.trim().is_empty();

        let popup_state = self.compute_omni_popup_state(cx);
        let has_popup = popup_state.is_some();
        let popup_selected_idx = match &popup_state {
            Some(p) if self.agent.omni_popup_last_key == p.popup_key() => self
                .agent
                .omni_popup_selected_idx
                .min(p.len().saturating_sub(1)),
            _ => 0,
        };
        let is_streaming = self.is_active_session_running();
        let running_elapsed = self.active_session_started_at().map(|t| {
            let s = t.elapsed().as_secs();
            format!("{}s", s)
        });

        let ctx_anchor = match (&self.snapshot.focused_table, &self.sheet.focused_sheet_column) {
            (Some(t), Some(col)) => format!("{} · {}", t.name, col),
            (Some(t), None) => t.name.clone(),
            (None, _) => self.snapshot.workspace_kind.display_title(),
        };
        let posture_lbl = self.snapshot.settings.security_posture.badge_label();
        let (_, sec_dot_col) =
            security_posture_visual(self.snapshot.settings.security_posture, pal);

        let in_agent_space = self.snapshot.stage == SpatialStage::AgentSpace;
        let has_live_decision = self.agent.agent_turns.iter().rev().any(|t| {
            t.pending_decision
                .as_ref()
                .is_some_and(|d| d.answered_choice.is_none() && d.reply_tx.lock().is_some())
        });
        // 在沉浸对话页内方案卡与审批卡已直接内联于对话流，非沉浸页（如看表态）才在指令舱上方浮现悬浮确认卡
        let active_decision: Option<(usize, crate::agent_view::PendingUserDecision)> = if !in_agent_space {
            self.agent
                .agent_turns
                .iter()
                .enumerate()
                .rev()
                .find_map(|(ti, t)| {
                    let dec = t.pending_decision.as_ref()?;
                    if dec.answered_choice.is_none() && dec.reply_tx.lock().is_some() {
                        Some((ti, dec.clone()))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let active_approval: Option<(usize, crate::agent_view::PendingToolApproval)> = if !in_agent_space {
            self.agent
                .agent_turns
                .iter()
                .enumerate()
                .rev()
                .find_map(|(ti, t)| {
                    let appr = t.pending_approval.as_ref()?;
                    if appr.decision_receipt.is_none() && appr.reply_tx.lock().is_some() {
                        Some((ti, appr.clone()))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let show_floating_reply =
            !in_agent_space && self.agent.agent_floating_bubble_open && !self.agent.agent_turns.is_empty();
        // 非沉浸页收起回复卡但 AI 仍在运行时，始终显示紧凑运行与「制止」状态条，绝不失控
        let show_minimized_running_pill = !in_agent_space && is_streaming && !show_floating_reply;
        let show_chips = !has_input
            && !has_popup
            && !is_streaming
            && !show_floating_reply
            && active_decision.is_none()
            && active_approval.is_none()
            && self.status_toast.is_none();
        let suggest_key = self.suggestion_context_key();
        let can_ai_suggest = self.can_request_ai_suggestions();
        let ai_suggest_loading =
            self.agent.ai_suggestions_loading_key.as_deref() == Some(suggest_key.as_str());
        let (contextual_chips, is_ai_sourced) = if show_chips {
            if let Some(ai_chips) = self.agent.ai_suggestions_cache.get(&suggest_key)
                && !ai_chips.is_empty()
            {
                (ai_chips.clone(), true)
            } else {
                (
                    compute_contextual_chips(&self.snapshot, self.sheet.focused_sheet_column.as_deref()),
                    false,
                )
            }
        } else {
            (Vec::new(), false)
        };

        let has_bottom_hscroll = self.snapshot.stage == SpatialStage::Sheet
            || self.snapshot.stage == SpatialStage::ExportStaging
            || (self.snapshot.stage == SpatialStage::ImportStaging
                && self
                    .snapshot
                    .import_session
                    .as_ref()
                    .is_some_and(|s| s.inspected_table_id.is_some()));
        let capsule_width = if in_agent_space { px(760.0) } else { px(672.0) };
        // 在表格页及全屏导入预演页自动抬高至 bottom 48px，让底栏 + 横向滚动条完全露出可拖动
        let bottom_offset = if has_bottom_hscroll { px(48.0) } else { px(22.0) };

        div()
            .absolute()
            .bottom(bottom_offset)
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            // 0. 悬浮态实时流式对话气泡卡（非沉浸态直接伴随工作台呈现结果，支持一键展开全屏沉浸空间）
            .when(show_floating_reply, |el| {
                el.child(self.render_floating_agent_reply_card(capsule_width, pal, ts, cx))
            })
            // 0.1. 非沉浸页折叠回复卡但 AI 仍在后台运行时：常驻极简进度 + 展开 + 一键「制止」胶囊
            .when(show_minimized_running_pill, |el| {
                let dur = running_elapsed.clone().unwrap_or_else(|| "0s".into());
                el.child(
                    div()
                        .id("hud-minimized-running-pill")
                        .occlude()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(pal.glass_panel)
                        .border_1()
                        .border_color(pal.pulse_border)
                        .shadow(pal.popover_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .items_center()
                        .gap(px(8.5))
                        .child(div().size(px(6.5)).rounded_full().bg(pal.pulse))
                        .child(
                            div()
                                .font_features(tabular_nums())
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_primary)
                                .child(format!("AI 正在分析… ({})", dur)),
                        )
                        .child(
                            div()
                                .id("hud-min-open-reply")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .hover(|s| s.opacity(0.85))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.agent.agent_floating_bubble_open = true;
                                    cx.notify();
                                }))
                                .child("查看"),
                        )
                        .child(
                            div()
                                .id("hud-min-stop-btn")
                                .cursor_pointer()
                                .px(px(8.5))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.cinnabar_soft)
                                .border_1()
                                .border_color(pal.cinnabar_danger)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg)
                                })
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.cinnabar_danger)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_active_agent_stream(cx);
                                }))
                                .child("制止"),
                        ),
                )
            })
            // 0.2. 非沉浸页悬浮决策问询卡
            .when_some(active_decision, |el, (dec_turn_idx, dec)| {
                el.child(self.render_floating_user_decision_card(
                    dec_turn_idx,
                    dec,
                    capsule_width,
                    pal,
                    ts,
                    cx,
                ))
            })
            // 0.25. 非沉浸页悬浮高危/写改审批提醒条
            .when_some(active_approval, |el, (appr_turn_idx, appr)| {
                let title = appr.request.title.clone();
                let is_l2 = appr.request.is_l2_mutation_preview;
                let fork_name = appr
                    .request
                    .suggested_new_table
                    .clone()
                    .unwrap_or_else(|| "结果表_修改版".into());
                el.child(
                    div()
                        .id("hud-approval-dock-card")
                        .occlude()
                        .w(capsule_width)
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(14.0))
                        .bg(pal.amber_soft)
                        .border_1()
                        .border_color(pal.amber_warn)
                        .shadow(pal.popover_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(vec_icon(IconName::TriangleAlert, 14.0, pal.amber_warn))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(ts.caption)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.ink_primary)
                                        .child(title),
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
                                        .id("hud-appr-ok")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(pal.jade_ok)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.jade_fg)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_tool_approval(
                                                appr_turn_idx,
                                                aurry_agent::ToolApprovalDecision::Approve,
                                                cx,
                                            );
                                        }))
                                        .child(if is_l2 { "确认生效" } else { "批准执行" }),
                                )
                                .when(is_l2, |r| {
                                    r.child(
                                        div()
                                            .id("hud-appr-fork")
                                            .cursor_pointer()
                                            .px(px(9.5))
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(pal.glass_pill)
                                            .border_1()
                                            .border_color(pal.accent_border)
                                            .text_size(px(10.5))
                                            .text_color(pal.accent)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.answer_pending_tool_approval(
                                                    appr_turn_idx,
                                                    aurry_agent::ToolApprovalDecision::SaveAsNewTable(
                                                        fork_name.clone(),
                                                    ),
                                                    cx,
                                                );
                                            }))
                                            .child("另存新表"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("hud-appr-reject")
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(pal.glass_pill)
                                        .border_1()
                                        .border_color(pal.glass_border)
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_muted)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_tool_approval(
                                                appr_turn_idx,
                                                aurry_agent::ToolApprovalDecision::Reject(None),
                                                cx,
                                            );
                                        }))
                                        .child("拒绝"),
                                ),
                        ),
                )
            })
            // 0.5. 动态情境灵光悬浮条（极简毛玻璃精工胶囊，悬停预告完整指令，支持一键调用大模型定制建议）
            .when(!contextual_chips.is_empty(), |el| {
                el.child(
                    div()
                        .max_w(capsule_width)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(px(6.5))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(contextual_chips.into_iter().enumerate().map(|(i, chip)| {
                            let run_prompt = chip.prompt.clone();
                            let tip_prompt = chip.prompt.clone();
                            let chip_tint = if is_ai_sourced {
                                pal.pulse
                            } else if chip.local_fast_path {
                                pal.accent
                            } else {
                                pal.pulse
                            };
                            div()
                                .id(("hud-ctx-chip", i))
                                .occlude()
                                .cursor_pointer()
                                .h(px(27.0))
                                .px(px(11.5))
                                .rounded_full()
                                .bg(pal.glass_panel_soft)
                                .border_1()
                                .border_color(if is_ai_sourced {
                                    pal.pulse.opacity(0.36)
                                } else {
                                    pal.glass_border
                                })
                                .shadow(pal.popover_shadow())
                                .hover(move |s| {
                                    s.border_color(chip_tint.opacity(0.75))
                                        .bg(pal.glass_panel)
                                        .text_color(pal.ink_primary)
                                })
                                .flex()
                                .items_center()
                                .gap(px(5.5))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.ink_secondary)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!("点击立即执行：{}", tip_prompt))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, win, cx| {
                                    this.handle_omni_submit(&run_prompt, win, cx);
                                }))
                                .child(vec_icon(IconName::Sparkles, 11.0, chip_tint))
                                .child(chip.label)
                        }))
                        .when(can_ai_suggest, |bar| {
                            bar.child(
                                div()
                                    .id("hud-ai-suggest-refresh")
                                    .occlude()
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(if ai_suggest_loading { 10.5 } else { 9.0 }))
                                    .rounded_full()
                                    .bg(if is_ai_sourced {
                                        pal.pulse_soft
                                    } else {
                                        pal.glass_panel_soft
                                    })
                                    .border_1()
                                    .border_color(if is_ai_sourced {
                                        pal.pulse_border
                                    } else {
                                        pal.glass_border
                                    })
                                    .shadow(pal.popover_shadow())
                                    .hover(|s| {
                                        s.border_color(pal.pulse).bg(pal.glass_panel)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(if is_ai_sourced {
                                            "当前为大模型动态建议 · 点击换一批"
                                        } else {
                                            "调用已配置大模型生成定制分析建议"
                                        })
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_ai_suggestions(true, cx);
                                    }))
                                    .child(vec_icon(
                                        IconName::RefreshCw,
                                        10.5,
                                        if ai_suggest_loading || is_ai_sourced {
                                            pal.pulse
                                        } else {
                                            pal.ink_muted
                                        },
                                    ))
                                    .when(ai_suggest_loading, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.pulse)
                                                .child("推演建议…"),
                                        )
                                    })
                                    .when(!ai_suggest_loading && is_ai_sourced, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.pulse)
                                                .child("AI 灵光"),
                                        )
                                    }),
                            )
                        }),
                )
            })
            // 1. 瞬态中文轻回执微标
            .when_some(self.status_toast.clone(), |el, msg| {
                el.child(
                    div()
                        .id("hud-ephemeral-toast")
                        .occlude()
                        .cursor_pointer()
                        .max_w(px(540.0))
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(pal.glass_hud)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.accent_border)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.status_toast = None;
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(ts.micro)
                        .text_color(pal.ink_primary)
                        .child(div().size(px(5.5)).rounded_full().bg(pal.accent))
                        .child(div().overflow_hidden().child(msg))
                        .child(vec_icon(IconName::X, 11.0, pal.ink_muted)),
                )
            })
            // 1.5 & 2. 统一键盘/鼠标协同 `@` 提及与 `/` 指令浮窗（共享唯一真源 + ↑↓ / Tab / ↵ / Esc 完整体验）
            .when_some(popup_state, |el, popup| match popup {
                OmniPopupState::Slash { items, query, .. } => el.child(
                    div()
                        .id("scifi-slash-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(13.0))
                        .bg(pal.glass_hud)
                        .shadow(pal.hud_glow_shadow(true))
                        .border_1()
                        .border_color(pal.pulse_border)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(div().w_full().h(px(1.5)).bg(pal.pulse))
                        .child(
                            div()
                                .px(px(13.0))
                                .py(px(6.5))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.pulse)
                                        .child(if query.is_empty() {
                                            "快捷指令与 0 Token 本地配方".to_string()
                                        } else {
                                            format!("匹配 /{}", query)
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_faint)
                                        .child("↑↓ 选择 · Tab / ↵ 执行 · Esc 关闭"),
                                ),
                        )
                        .child(
                            div()
                                .max_h(px(268.0))
                                .overflow_y_scrollbar()
                                .p(px(6.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(items.into_iter().enumerate().map(
                                    |(i, (trig, desc, badge_kind))| {
                                        let is_active = i == popup_selected_idx;
                                        let trig_run = trig.clone();
                                        let (badge_bg, badge_fg, badge_txt) = match badge_kind {
                                            2 => (pal.pulse_soft, pal.pulse, "JS 配方"),
                                            1 => (pal.accent_soft, pal.accent, "AI 口令"),
                                            _ => (pal.surface_subtle, pal.ink_muted, "内置"),
                                        };
                                        div()
                                            .id(("slash-radar-item", i))
                                            .cursor_pointer()
                                            .relative()
                                            .px(px(10.0))
                                            .py(px(6.5))
                                            .rounded(px(8.0))
                                            .when(is_active, |d| d.bg(pal.pulse_soft))
                                            .hover(|s| s.bg(pal.pulse_soft))
                                            .on_hover(cx.listener(move |this, &hovered, _, cx| {
                                                if hovered && this.agent.omni_popup_selected_idx != i
                                                {
                                                    this.agent.omni_popup_selected_idx = i;
                                                    cx.notify();
                                                }
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.agent.omni_popup_selected_idx = 0;
                                                this.agent.omni_popup_dismissed_anchor = None;
                                                this.omni_input.update(cx, |st, cx| {
                                                    st.set_value("", win, cx);
                                                });
                                                this.handle_omni_submit(&trig_run, win, cx);
                                            }))
                                            .when(is_active, |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .left(px(2.0))
                                                        .top(px(5.0))
                                                        .bottom(px(5.0))
                                                        .w(px(2.5))
                                                        .rounded_full()
                                                        .bg(pal.pulse),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .px(px(5.5))
                                                            .py(px(1.5))
                                                            .rounded(px(4.0))
                                                            .bg(badge_bg)
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(badge_fg)
                                                            .child(badge_txt),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(mono_font_family())
                                                            .text_size(ts.body)
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.ink_primary)
                                                            .child(trig),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .max_w(px(330.0))
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_muted)
                                                            .child(desc),
                                                    )
                                                    .when(is_active, |r| {
                                                        r.child(
                                                            div()
                                                                .px(px(5.0))
                                                                .py(px(1.0))
                                                                .rounded(px(4.0))
                                                                .bg(pal.surface)
                                                                .border_1()
                                                                .border_color(pal.pulse_border)
                                                                .font_family(mono_font_family())
                                                                .text_size(px(9.5))
                                                                .text_color(pal.pulse)
                                                                .child("↵"),
                                                        )
                                                    }),
                                            )
                                    },
                                )),
                        ),
                ),
                OmniPopupState::At {
                    anchor_byte,
                    cursor_byte,
                    query,
                    items,
                    ..
                } => el.child(
                    div()
                        .id("scifi-at-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(13.0))
                        .bg(pal.glass_hud)
                        .shadow(pal.hud_glow_shadow(true))
                        .border_1()
                        .border_color(pal.accent_border)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(div().w_full().h(px(1.5)).bg(pal.accent))
                        .child(
                            div()
                                .px(px(13.0))
                                .py(px(6.5))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .child(if query.is_empty() {
                                            "引用数据表与字段（优先当前表 · 支持拼音首字母）"
                                                .to_string()
                                        } else {
                                            format!("匹配 @{}（{} 项）", query, items.len())
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_faint)
                                        .child("↑↓ 选择 · Tab / ↵ 插入 · Esc 关闭"),
                                ),
                        )
                        .child(if items.is_empty() {
                            div()
                                .px(px(14.0))
                                .py(px(14.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.caption)
                                .text_color(pal.ink_muted)
                                .child(format!("未找到匹配「{}」的数据表或字段", query))
                                .child(
                                    div()
                                        .text_size(ts.micro)
                                        .text_color(pal.ink_faint)
                                        .child("按 Esc 或 ↵ 关闭浮窗"),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .max_h(px(284.0))
                                .overflow_y_scrollbar()
                                .p(px(6.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(items.into_iter().enumerate().map(|(i, cand)| {
                                    let is_active = i == popup_selected_idx;
                                    let (icon, kind_tag, tag_col) = match cand.item.kind {
                                        CompletionKind::Table => {
                                            (IconName::Table2, "表", pal.accent)
                                        }
                                        CompletionKind::Column => {
                                            (IconName::Columns3, "列", pal.pulse)
                                        }
                                        CompletionKind::Schema => {
                                            (IconName::Layers, "区", pal.jade_ok)
                                        }
                                    };
                                    let repl = cand.replacement.clone();

                                    div()
                                        .id(("scifi-at-item", i))
                                        .cursor_pointer()
                                        .relative()
                                        .px(px(10.0))
                                        .py(px(6.5))
                                        .rounded(px(8.0))
                                        .when(is_active, |d| d.bg(pal.accent_soft))
                                        .hover(|s| s.bg(pal.accent_soft))
                                        .on_hover(cx.listener(move |this, &hovered, _, cx| {
                                            if hovered && this.agent.omni_popup_selected_idx != i {
                                                this.agent.omni_popup_selected_idx = i;
                                                cx.notify();
                                            }
                                        }))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.accept_omni_at_candidate(
                                                anchor_byte,
                                                cursor_byte,
                                                repl.clone(),
                                                win,
                                                cx,
                                            );
                                        }))
                                        .when(is_active, |d| {
                                            d.child(
                                                div()
                                                    .absolute()
                                                    .left(px(2.0))
                                                    .top(px(5.0))
                                                    .bottom(px(5.0))
                                                    .w(px(2.5))
                                                    .rounded_full()
                                                    .bg(pal.accent),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(7.5))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px(px(5.0))
                                                        .py(px(1.5))
                                                        .rounded(px(4.0))
                                                        .bg(pal.surface_subtle)
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(tag_col)
                                                        .child(kind_tag),
                                                )
                                                .child(vec_icon(icon, 13.0, tag_col))
                                                .child(
                                                    div()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(ts.body)
                                                        .font_weight(if cand.is_focused_scope
                                                            || is_active
                                                        {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::MEDIUM
                                                        })
                                                        .text_color(pal.ink_primary)
                                                        .child(cand.item.display_name),
                                                )
                                                .when(!cand.item.pinyin_initials.is_empty(), |r| {
                                                    r.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .font_family(mono_font_family())
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_faint)
                                                            .child(cand.item.pinyin_initials),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.5))
                                                .child(
                                                    div()
                                                        .max_w(px(200.0))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(ts.micro)
                                                        .text_color(if cand.is_focused_scope {
                                                            pal.accent
                                                        } else {
                                                            pal.ink_muted
                                                        })
                                                        .child(cand.badge_hint),
                                                )
                                                .when(is_active, |r| {
                                                    r.child(
                                                        div()
                                                            .px(px(5.0))
                                                            .py(px(1.0))
                                                            .rounded(px(4.0))
                                                            .bg(pal.surface)
                                                            .border_1()
                                                            .border_color(pal.accent_border)
                                                            .font_family(mono_font_family())
                                                            .text_size(px(9.5))
                                                            .text_color(pal.accent)
                                                            .child("↵"),
                                                    )
                                                }),
                                        )
                                }))
                                .into_any_element()
                        }),
                ),
            })
            // 3. 单行/多行自生长智能对话框本体（捕获阶段键盘路由 + 可点击可见范围胶囊 + 醒目「制止」键）
            .child(
                div()
                    .id("aurry-floating-agent-hud")
                    .occlude()
                    .w(capsule_width)
                    .rounded(px(if is_multiline { 15.0 } else { 14.0 }))
                    .bg(pal.glass_hud)
                    .shadow(pal.hud_glow_shadow(is_multiline || has_input || is_streaming))
                    .border_1()
                    .border_color(if is_streaming {
                        pal.pulse_border
                    } else if is_multiline {
                        pal.accent
                    } else if has_input {
                        pal.accent_border
                    } else {
                        pal.border_strong
                    })
                    .overflow_hidden()
                    .relative()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, win, cx| {
                        this.handle_omni_capture_key_down(ev, win, cx);
                    }))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .bg(if is_streaming {
                                pal.pulse
                            } else if is_multiline || has_input {
                                pal.accent
                            } else {
                                pal.specular_top
                            }),
                    )
                    // 挂起方案问询态提示条（明确告知此时回车即答复上方问询，消除逻辑困惑）
                    .when(has_live_decision, |el| {
                        el.child(
                            div()
                                .px(px(14.0))
                                .py(px(5.0))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .bg(pal.pulse_soft)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_color(pal.pulse)
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(div().size(px(5.0)).rounded_full().bg(pal.pulse))
                                        .child("正在回复上方方案问询 · 输入自定义意见按回车提交"),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_muted)
                                        .child("或点击右侧「制止」取消"),
                                ),
                        )
                    })
                    // 多行展开态顶部提示条
                    .when(is_multiline && !has_live_decision, |el| {
                        el.child(
                            div()
                                .px(px(14.0))
                                .py(px(5.0))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .bg(pal.accent_soft)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(ts.micro)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_color(pal.accent)
                                        .child(div().size(px(5.0)).rounded_full().bg(pal.accent))
                                        .child("多行指令模式"),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_muted)
                                        .child("Shift + 回车换行 · 回车发送"),
                                ),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .pl(px(10.0))
                            .pr(px(9.0))
                            .py(px(7.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            // 左侧当前焦点锚点（展示当前打开的表与安全护栏状态，AI 自由按需访问全库不限表；点击可快速 @ 引用表）
                            .child(
                                div()
                                    .id("hud-ctx-anchor")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(format!(
                                            "当前焦点 · {}（AI 可按需自由查看全库所有表，点击插入 @ 引用）",
                                            posture_lbl
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.agent.omni_popup_dismissed_anchor = None;
                                        this.agent.omni_popup_selected_idx = 0;
                                        this.omni_input.update(cx, |st, cx| {
                                            let cur = st.value().to_string();
                                            let caret = floor_char_boundary(&cur, st.cursor());
                                            let prev = cur[..caret].chars().next_back();
                                            if prev != Some('@') {
                                                let need_space = prev.is_some_and(|c| {
                                                    !c.is_whitespace() && c != '(' && c != '，'
                                                });
                                                st.insert(
                                                    if need_space { " @" } else { "@" },
                                                    win,
                                                    cx,
                                                );
                                            }
                                            st.focus(win, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(5.5))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(sec_dot_col),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(126.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(ts.micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.accent)
                                            .child(ctx_anchor),
                                    ),
                            )
                            // 单行起步、自动多行生长输入域
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(pal.ink_primary)
                                    .child(
                                        Textarea::new(&self.omni_input)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                            )
                            // 快捷 @ 索引触发键（光标原位插入 `@`，绝不清空后文或跳回行首）
                            .child(
                                div()
                                    .id("hud-at-trigger")
                                    .cursor_pointer()
                                    .size(px(27.0))
                                    .rounded(px(6.5))
                                    .bg(pal.surface_subtle)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.accent_border)
                                            .bg(pal.accent_soft)
                                    })
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("引用数据表或字段 (@)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.agent.omni_popup_dismissed_anchor = None;
                                        this.agent.omni_popup_selected_idx = 0;
                                        this.omni_input.update(cx, |st, cx| {
                                            let cur = st.value().to_string();
                                            let caret = floor_char_boundary(&cur, st.cursor());
                                            let prev = cur[..caret].chars().next_back();
                                            if prev != Some('@') {
                                                let need_space = prev.is_some_and(|c| {
                                                    !c.is_whitespace() && c != '(' && c != '，'
                                                });
                                                st.insert(
                                                    if need_space { " @" } else { "@" },
                                                    win,
                                                    cx,
                                                );
                                            }
                                            st.focus(win, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::AtSign, 12.5, pal.ink_secondary)),
                            )
                            // 自然内嵌在指令舱右侧的「悬浮 ⇄ 全屏沉浸模式」折跃开关（⌘J）
                            .child(
                                div()
                                    .id("hud-immersive-toggle")
                                    .cursor_pointer()
                                    .size(px(27.0))
                                    .rounded(px(6.5))
                                    .border_1()
                                    .when(in_agent_space, |d| {
                                        d.bg(pal.pulse).border_color(pal.pulse)
                                    })
                                    .when(!in_agent_space, |d| {
                                        d.bg(pal.pulse_soft)
                                            .border_color(pal.pulse_border)
                                            .hover(|s| {
                                                s.bg(pal.accent_soft)
                                                    .border_color(pal.accent_border)
                                            })
                                    })
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(if in_agent_space {
                                            "收起为悬浮对话框 (⌘J)"
                                        } else {
                                            "展开全屏沉浸对话 (⌘J)"
                                        })
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.toggle_immersive_agent_mode(win, cx);
                                    }))
                                    .child(vec_icon(
                                        if in_agent_space {
                                            IconName::Minimize2
                                        } else {
                                            IconName::Maximize2
                                        },
                                        12.5,
                                        if in_agent_space {
                                            gpui_kit::white()
                                        } else {
                                            pal.pulse
                                        },
                                    )),
                            )
                            // 运行态显示醒目红色「制止」胶囊（随时 0ms 秒断 LLM / 工具 / QuickJS / 问询），空闲态显示发送键
                            .child(if is_streaming {
                                div()
                                    .id("hud-stop-stream-btn")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(10.0))
                                    .rounded(px(7.0))
                                    .bg(pal.cinnabar_danger)
                                    .hover(|s| s.opacity(0.88))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(5.0))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("立即制止 AI 生成与工具执行 (Esc)")
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stop_active_agent_stream(cx);
                                    }))
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .rounded(px(1.5))
                                            .bg(pal.cinnabar_fg),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.cinnabar_fg)
                                            .child("制止"),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .id("hud-send-btn")
                                    .cursor_pointer()
                                    .size(px(27.0))
                                    .rounded(px(6.5))
                                    .bg(if has_input {
                                        pal.accent
                                    } else {
                                        pal.surface_subtle
                                    })
                                    .border_1()
                                    .border_color(if has_input {
                                        pal.accent
                                    } else {
                                        pal.border
                                    })
                                    .hover(|s| s.opacity(0.9))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("发送指令 (回车)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let raw = this.omni_input.read(cx).value().to_string();
                                        let trimmed = raw.trim().to_string();
                                        if !trimmed.is_empty() {
                                            this.agent.omni_popup_dismissed_anchor = None;
                                            this.omni_input
                                                .update(cx, |s, cx| s.set_value("", win, cx));
                                            this.handle_omni_submit(&trimmed, win, cx);
                                        }
                                    }))
                                    .child(vec_icon(
                                        IconName::ArrowUp,
                                        13.0,
                                        if has_input {
                                            pal.accent_fg
                                        } else {
                                            pal.ink_muted
                                        },
                                    ))
                                    .into_any_element()
                            }),
                    ),
            )
    }

    /// 悬浮态实时流式对话伴生舱（重塑为通透悬浮毛玻璃形态：顶部光谱微光 + 智能跟随滚动 + 博物馆级 Markdown + 步骤/图表直达）
    fn render_floating_agent_reply_card(
        &self,
        width: Pixels,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(turn) = self.agent.agent_turns.last().cloned() else {
            return div().into_any_element();
        };
        let has_pending_mut = self.snapshot.pending_mutation.is_some();
        let show_l2 = turn.pending_l2.is_some() && has_pending_mut;
        let step_n = turn.execution_steps.len();
        let chart_n = turn
            .execution_steps
            .iter()
            .map(|s| s.charts.len())
            .sum::<usize>()
            .max(usize::from(turn.chart.is_some()));
        let has_artifacts = step_n > 0 || turn.artifact.is_some() || turn.chart.is_some();
        let response_copy = turn.response.clone();
        let chat_px = (self.snapshot.settings.chat_font_size - 0.5).clamp(12.0, 18.0);
        let code_font = resolve_editor_font_family(&self.snapshot.settings.editor_font_family);
        let accent_glow = if turn.is_streaming {
            pal.pulse
        } else if turn.error.is_some() {
            pal.amber_warn
        } else {
            pal.accent
        };

        div()
            .id("hud-floating-agent-reply")
            .occlude()
            .relative()
            .w(width)
            .max_h(px(388.0))
            .rounded(px(16.0))
            .bg(pal.glass_panel)
            .shadow(pal.glass_panel_shadow(Some(accent_glow)))
            .border_1()
            .border_color(if turn.is_streaming {
                pal.pulse_border
            } else {
                pal.glass_border
            })
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            // 顶部 1.5px 光谱微光丝
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(28.0))
                    .right(px(28.0))
                    .h(px(1.5))
                    .rounded_full()
                    .bg(accent_glow.opacity(0.62)),
            )
            // 顶部精工状态栏
            .child(
                div()
                    .px(px(15.0))
                    .py(px(9.5))
                    .border_b_1()
                    .border_color(pal.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(if turn.is_streaming {
                                        pal.pulse
                                    } else if turn.error.is_some() {
                                        pal.amber_warn
                                    } else {
                                        pal.jade_ok
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(ts.caption)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child(turn.prompt.clone()),
                            )
                            .when(has_artifacts, |d| {
                                d.child(
                                    div()
                                        .id("hud-reply-jump-steps")
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .px(px(7.5))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .border_1()
                                        .border_color(pal.accent_border)
                                        .hover(|s| s.opacity(0.86))
                                        .font_features(tabular_nums())
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .on_click(cx.listener(|this, _, win, cx| {
                                            this.agent.agent_floating_bubble_open = false;
                                            this.agent.agent_right_pane_open = true;
                                            this.agent.agent_right_tab = AgentRightTab::Artifacts;
                                            this.toggle_immersive_agent_mode(win, cx);
                                        }))
                                        .child(if chart_n > 0 {
                                            format!("{} 步 · {} 图表", step_n.max(1), chart_n)
                                        } else {
                                            format!("{} 步产物", step_n.max(1))
                                        }),
                                )
                            })
                            .when_some(turn.airlock_badge, |d, (fpe_n, ent_n, pos)| {
                                if pos == SecurityPosture::PublicAirlock && (fpe_n > 0 || ent_n > 0)
                                {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(pal.jade_soft)
                                            .border_1()
                                            .border_color(pal.jade_ok.opacity(0.35))
                                            .text_size(px(9.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.jade_ok)
                                            .child(format!("脱敏 FF1×{} 代号×{}", fpe_n, ent_n)),
                                    )
                                } else {
                                    d
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.5))
                            .when(turn.is_streaming, |row| {
                                row.child(
                                    div()
                                        .id("hud-reply-stop-btn")
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(pal.cinnabar_soft)
                                        .border_1()
                                        .border_color(pal.cinnabar_danger)
                                        .hover(|s| {
                                            s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg)
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.cinnabar_danger)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.stop_active_agent_stream(cx);
                                        }))
                                        .child(
                                            div()
                                                .size(px(6.5))
                                                .rounded(px(1.5))
                                                .bg(pal.cinnabar_danger),
                                        )
                                        .child("制止"),
                                )
                            })
                            .when(!response_copy.trim().is_empty(), |row| {
                                let cp = response_copy.clone();
                                row.child(
                                    div()
                                        .id("hud-reply-copy-btn")
                                        .cursor_pointer()
                                        .size(px(24.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(|window, cx| Tooltip::new("复制回复全文").build(window, cx))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                cp.clone(),
                                            ));
                                            this.show_ephemeral_toast("已复制回复全文", cx);
                                        }))
                                        .child(vec_icon(IconName::Copy, 11.5, pal.ink_muted)),
                                )
                            })
                            .child(
                                div()
                                    .id("hud-reply-expand-full")
                                    .cursor_pointer()
                                    .px(px(9.5))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(pal.pulse_soft)
                                    .border_1()
                                    .border_color(pal.pulse_border)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.pulse)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.agent.agent_floating_bubble_open = false;
                                        this.toggle_immersive_agent_mode(win, cx);
                                    }))
                                    .child(vec_icon(IconName::Maximize2, 10.0, pal.pulse))
                                    .child("沉浸空间"),
                            )
                            .child(
                                div()
                                    .id("hud-reply-close")
                                    .cursor_pointer()
                                    .size(px(24.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(|window, cx| Tooltip::new("收起浮窗").build(window, cx))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.agent.agent_floating_bubble_open = false;
                                        cx.notify();
                                    }))
                                    .child(vec_icon(IconName::X, 12.0, pal.ink_muted)),
                            ),
                    ),
            )
            // 智能跟随可滚动内容体（直接绑定持久化 hud_reply_scroll_handle）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("hud-reply-scroll-area")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.agent.hud_reply_scroll_handle)
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                this.on_hud_reply_wheel(ev, cx);
                            }))
                            .px(px(16.0))
                            .py(px(12.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .when(!turn.traces.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(5.5))
                                        .children(turn.traces.iter().enumerate().map(|(ti, tr)| {
                                            let (col, bg) = match tr.status {
                                                TraceStatus::Running => (pal.accent, pal.accent_soft),
                                                TraceStatus::Done => (pal.jade_ok, pal.jade_soft),
                                                TraceStatus::Info => (pal.pulse, pal.pulse_soft),
                                                TraceStatus::Error => {
                                                    (pal.cinnabar_danger, pal.cinnabar_soft)
                                                }
                                            };
                                            div()
                                                .id(("hud-trace-pill", ti))
                                                .cursor_pointer()
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .rounded_full()
                                                .bg(bg)
                                                .border_1()
                                                .border_color(col.opacity(0.28))
                                                .hover(|s| s.opacity(0.88))
                                                .flex()
                                                .items_center()
                                                .gap(px(4.5))
                                                .text_size(px(10.0))
                                                .text_color(col)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.agent.agent_floating_bubble_open = false;
                                                    this.agent.agent_right_pane_open = true;
                                                    this.agent.agent_right_tab = AgentRightTab::Artifacts;
                                                    this.agent.selected_artifact_step
                                                        .insert(turn.id, Some(ti));
                                                    this.toggle_immersive_agent_mode(win, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .size(px(4.5))
                                                        .rounded_full()
                                                        .bg(col),
                                                )
                                                .child(format!("#{} {} · {}", ti + 1, tr.code, tr.detail))
                                        })),
                                )
                            })
                            .when(turn.is_streaming && turn.response.trim().is_empty(), |el| {
                                let status_line = if turn.thinking.trim().is_empty() {
                                    "正在分析数据结构并规划操作…".to_string()
                                } else {
                                    let tail: String = turn
                                        .thinking
                                        .replace('\n', " ")
                                        .chars()
                                        .rev()
                                        .take(64)
                                        .collect::<Vec<_>>()
                                        .into_iter()
                                        .rev()
                                        .collect();
                                    format!("深度推演中：{}", tail)
                                };
                                el.child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(ts.caption)
                                        .text_color(pal.pulse)
                                        .child(status_line),
                                )
                            })
                            .when(!turn.response.trim().is_empty(), |el| {
                                el.child(render_editorial_markdown(
                                    ("hud-reply-md", turn.id),
                                    &turn.response,
                                    turn.is_streaming,
                                    chat_px,
                                    pal,
                                    code_font.clone(),
                                    cx.entity(),
                                ))
                            })
                            .when_some(turn.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .px(px(11.0))
                                        .py(px(8.0))
                                        .rounded(px(9.0))
                                        .bg(pal.amber_soft)
                                        .border_1()
                                        .border_color(pal.amber_warn.opacity(0.45))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(ts.micro)
                                                .text_color(pal.ink_primary)
                                                .child(err),
                                        )
                                        .child(
                                            div()
                                                .id("hud-reply-open-prefs")
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.5))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.agent.agent_floating_bubble_open = false;
                                                    this.open_preferences_section(
                                                        crate::workspace::ControlSection::Assistant,
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("智能助手设置"),
                                        ),
                                )
                            })
                            .when(show_l2, |el| {
                                let (tbl_nm, _, affected) =
                                    turn.pending_l2.clone().unwrap_or_default();
                                el.child(
                                    div()
                                        .pt(px(4.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(pal.amber_warn)
                                                .child(format!(
                                                    "{} 待生效 ({} 行)：",
                                                    tbl_nm, affected
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("hud-l2-ok")
                                                .cursor_pointer()
                                                .px(px(10.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.jade_ok)
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.jade_fg)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::CommitPendingMutation,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                    this.show_ephemeral_toast("修改已生效", cx);
                                                }))
                                                .child("确认生效"),
                                        )
                                        .child(
                                            div()
                                                .id("hud-l2-cancel")
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.glass_pill)
                                                .border_1()
                                                .border_color(pal.glass_border)
                                                .text_size(px(10.5))
                                                .text_color(pal.ink_muted)
                                                .on_click(cx.listener(|this, _, win, cx| {
                                                    this.apply_action(
                                                        WorkbenchAction::CancelPendingMutation,
                                                        "用户",
                                                        win,
                                                        cx,
                                                    );
                                                }))
                                                .child("放弃"),
                                        ),
                                )
                            })
                            .when(!turn.tweaks.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .children(turn.tweaks.iter().enumerate().map(|(ti, tw)| {
                                            let rerun = tw.rerun_prompt.clone();
                                            div()
                                                .id(("hud-tweak-chip", ti))
                                                .cursor_pointer()
                                                .px(px(9.0))
                                                .py(px(3.0))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent_border)
                                                .hover(|s| s.opacity(0.88))
                                                .text_size(px(10.5))
                                                .text_color(pal.accent)
                                                .on_click(cx.listener(move |this, _, win, cx| {
                                                    this.handle_omni_submit(&rerun, win, cx);
                                                }))
                                                .child(format!(
                                                    "{}: {} ⇄ {}",
                                                    tw.label, tw.current_value, tw.next_label
                                                ))
                                        })),
                                )
                            }),
                    )
                    .child(Scrollbar::vertical(&self.agent.hud_reply_scroll_handle)),
            )
            .into_any_element()
    }

    /// v4.5 锚定于智能对话框正上方的高质感交互决策问询卡（自动折行绝不溢出 · 序号方案行 · 兼容下方直接键入自定义答复）
    fn render_floating_user_decision_card(
        &self,
        turn_idx: usize,
        dec: crate::agent_view::PendingUserDecision,
        capsule_width: Pixels,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let question = dec.request.question.clone();
        let hint = dec
            .request
            .context_hint
            .clone()
            .filter(|h| !h.trim().is_empty());
        let options = dec.request.options.clone();
        let allow_custom = dec.request.allow_custom;

        div()
            .id("hud-decision-dock-card")
            .occlude()
            .w(capsule_width)
            .max_h(px(340.0))
            .rounded(px(16.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.accent_border)
            .shadow(pal.popover_shadow())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            // 顶部极光细线
            .child(
                div()
                    .w_full()
                    .h(px(2.0))
                    .bg(pal.accent.opacity(0.72)),
            )
            .child(
                div()
                    .id("hud-decision-scroll-body")
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    // 顶标行：左侧精工状态徽章 + 右侧极轻自定义提示
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.5))
                                    .px(px(8.5))
                                    .py(px(2.5))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent)
                                    .child(vec_icon(IconName::Sparkles, 11.0, pal.accent))
                                    .child("请确认处理方案"),
                            )
                            .when(allow_custom, |d| {
                                d.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_faint)
                                        .child("点选下方方案，或直接在输入框键入自定义要求"),
                                )
                            }),
                    )
                    // 核心问题文本（独立块级容器，完整自动换行绝不裁切）
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(13.5))
                            .line_height(relative(1.52))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(question),
                    )
                    // 可选背景提示（柔和次级信息，自动折行）
                    .when_some(hint, |d, h| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .px(px(10.0))
                                .py(px(6.5))
                                .rounded(px(8.0))
                                .bg(pal.surface_subtle)
                                .text_size(px(11.5))
                                .line_height(relative(1.48))
                                .text_color(pal.ink_muted)
                                .child(h),
                        )
                    })
                    // 全宽序号方案列表（Linear / Raycast 质感）
                    .when(!options.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .children(options.into_iter().enumerate().map(|(oi, opt)| {
                                    let lbl = opt.label.clone();
                                    let desc = opt
                                        .description
                                        .clone()
                                        .filter(|s| !s.trim().is_empty());
                                    let is_rec = opt.recommended;
                                    let send_choice = lbl.clone();
                                    div()
                                        .id(("dock-ask-opt", turn_idx * 32 + oi))
                                        .cursor_pointer()
                                        .w_full()
                                        .px(px(11.0))
                                        .py(px(8.5))
                                        .rounded(px(10.0))
                                        .bg(if is_rec {
                                            pal.accent_soft
                                        } else {
                                            pal.surface_subtle
                                        })
                                        .border_1()
                                        .border_color(if is_rec {
                                            pal.accent_border
                                        } else {
                                            pal.border
                                        })
                                        .hover(|s| {
                                            let hov_bg = pal.dock_item_hover();
                                            s.border_color(pal.accent).bg(hov_bg)
                                        })
                                        .flex()
                                        .items_start()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_pending_user_decision(
                                                turn_idx,
                                                send_choice.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .mt(px(1.0))
                                                .flex_shrink_0()
                                                .size(px(20.0))
                                                .rounded(px(6.0))
                                                .bg(if is_rec {
                                                    pal.accent
                                                } else {
                                                    pal.surface
                                                })
                                                .border_1()
                                                .border_color(if is_rec {
                                                    pal.accent
                                                } else {
                                                    pal.border_strong
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .font_family(mono_font_family())
                                                .font_features(tabular_nums())
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_rec {
                                                    pal.accent_fg
                                                } else {
                                                    pal.ink_secondary
                                                })
                                                .child(format!("{}", oi + 1)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.5))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(
                                                            div()
                                                                .text_size(ts.caption)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.ink_primary)
                                                                .child(lbl),
                                                        )
                                                        .when(is_rec, |b| {
                                                            b.child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .px(px(6.0))
                                                                    .py(px(1.0))
                                                                    .rounded_full()
                                                                    .bg(pal.accent)
                                                                    .text_size(px(9.5))
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(pal.accent_fg)
                                                                    .child("推荐"),
                                                            )
                                                        }),
                                                )
                                                .when_some(desc, |b, dtxt| {
                                                    b.child(
                                                        div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_size(px(11.5))
                                                            .line_height(relative(1.45))
                                                            .text_color(pal.ink_muted)
                                                            .child(dtxt),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .mt(px(3.0))
                                                .flex_shrink_0()
                                                .child(vec_icon(
                                                    IconName::ArrowRight,
                                                    13.0,
                                                    if is_rec {
                                                        pal.accent
                                                    } else {
                                                        pal.ink_faint
                                                    },
                                                )),
                                        )
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// 精密数据库切换浮窗
    pub(crate) fn render_db_switcher_sheet(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_mem = self.snapshot.workspace_kind.is_in_memory();
        let has_tables = !self.snapshot.folio_cards.is_empty();
        let recents = self.snapshot.recent_user_dbs.clone();

        div()
            .id("db-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.db_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("db-menu-card")
                    .occlude()
                    .absolute()
                    .top(px(46.0))
                    .left(px(14.0))
                    .w(px(296.0))
                    .p(px(8.0))
                    .rounded(px(12.0))
                    .bg(pal.surface_elevated)
                    .shadow(pal.popover_shadow())
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(is_mem && has_tables, |el| {
                        el.child(self.render_menu_row(
                            "menu-save-mem-db",
                            IconName::Save,
                            pal.accent,
                            "落盘保存为用户库…",
                            true,
                            pal,
                            ts,
                            cx,
                            |this, win, cx| {
                                this.db_menu_open = false;
                                this.pick_and_save_memory_db(false, win, cx);
                            },
                        ))
                    })
                    .child(self.render_menu_row(
                        "menu-open-mem",
                        IconName::Orbit,
                        pal.accent,
                        "新建空白内存工作台",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.apply_action(
                                WorkbenchAction::OpenMemoryWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-create-user-db",
                        IconName::DatabasePlus,
                        pal.jade_ok,
                        "新建本地数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(true, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-open-user-db",
                        IconName::FolderOpen,
                        pal.ink_secondary,
                        "打开本地数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_open_user_db(false, win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-attach-ref-db",
                        IconName::Link2,
                        pal.ink_secondary,
                        "挂载协同数据库…",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.pick_and_attach_external(win, cx);
                        },
                    ))
                    .child(self.render_menu_row(
                        "menu-seed-demo",
                        IconName::Sparkles,
                        pal.pulse,
                        "载入示例数据集",
                        false,
                        pal,
                        ts,
                        cx,
                        |this, win, cx| {
                            this.db_menu_open = false;
                            this.apply_action(
                                WorkbenchAction::SeedSampleAuditWorkspace,
                                "用户",
                                win,
                                cx,
                            );
                        },
                    ))
                    // Phase 3：多 `.duckdb` 协同工作区管理器（展示全部已挂载库，支持一键切换 只读/读写 与 卸载）
                    .when(!self.snapshot.attached_databases.is_empty(), |el| {
                        let attached = self.snapshot.attached_databases.clone();
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(3.5))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.ink_faint)
                                            .child(format!("已挂载协同库 ({})", attached.len())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(9.5))
                                            .text_color(pal.ink_faint)
                                            .child("跨库 SQL 直接联合查询"),
                                    ),
                            )
                            .children(attached.into_iter().enumerate().map(|(idx, db)| {
                                let alias_toggle = db.alias.clone();
                                let alias_detach = db.alias.clone();
                                let ro = db.read_only;
                                let path_hint = db
                                    .path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("外部库")
                                    .to_string();
                                div()
                                    .id(("menu-attached-db", idx))
                                    .px(px(9.0))
                                    .py(px(6.5))
                                    .rounded(px(7.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.5))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.5))
                                                    .child(vec_icon(
                                                        IconName::Link2,
                                                        11.5,
                                                        if ro { pal.accent } else { pal.amber_warn },
                                                    ))
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.ink_primary)
                                                            .child(db.alias),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .pl(px(17.0))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .font_features(tabular_nums())
                                                    .text_size(px(10.0))
                                                    .text_color(pal.ink_faint)
                                                    .child(format!(
                                                        "{} · {} 张表",
                                                        path_hint, db.table_count
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .id(("menu-attached-mode", idx))
                                                    .cursor_pointer()
                                                    .px(px(6.5))
                                                    .py(px(2.0))
                                                    .rounded_full()
                                                    .bg(if ro {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.amber_soft
                                                    })
                                                    .border_1()
                                                    .border_color(if ro {
                                                        pal.accent_border
                                                    } else {
                                                        pal.amber_warn.opacity(0.45)
                                                    })
                                                    .hover(|s| s.opacity(0.85))
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if ro {
                                                        pal.accent
                                                    } else {
                                                        pal.amber_warn
                                                    })
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(if ro {
                                                            "当前只读挂载（点击切换为可读写模式）"
                                                        } else {
                                                            "当前读写挂载（点击切回安全只读模式）"
                                                        })
                                                        .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.apply_action(
                                                                WorkbenchAction::ToggleAttachedDatabaseMode {
                                                                    alias: alias_toggle.clone(),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(if ro { "只读" } else { "读写" }),
                                            )
                                            .child(
                                                div()
                                                    .id(("menu-attached-detach", idx))
                                                    .cursor_pointer()
                                                    .p(px(3.5))
                                                    .rounded_full()
                                                    .hover(|s| s.bg(pal.cinnabar_soft))
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("卸载此协同数据库")
                                                            .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, win, cx| {
                                                            this.apply_action(
                                                                WorkbenchAction::DetachExternalDatabase {
                                                                    alias: alias_detach.clone(),
                                                                },
                                                                "用户",
                                                                win,
                                                                cx,
                                                            );
                                                            this.show_ephemeral_toast(
                                                                "已安全卸载协同数据库",
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(vec_icon(
                                                        IconName::X,
                                                        11.0,
                                                        pal.ink_muted,
                                                    )),
                                            ),
                                    )
                            }))
                    })
                    .when(!recents.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(pal.hairline))
                            .children(recents.into_iter().enumerate().map(|(i, r)| {
                                let p = r.path.clone();
                                div()
                                    .id(("menu-recent", i))
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(7.5))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(ts.caption)
                                    .text_color(pal.ink_primary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        this.apply_action(
                                            WorkbenchAction::OpenUserDatabase {
                                                path: p.clone(),
                                                create: false,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(vec_icon(
                                                IconName::Database,
                                                12.5,
                                                pal.jade_ok,
                                            ))
                                            .child(r.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(ts.micro)
                                            .text_color(pal.ink_faint)
                                            .child(format_warm_time(r.last_opened_ts)),
                                    )
                            }))
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_menu_row(
        &self,
        id: &'static str,
        icon: IconName,
        icon_color: Hsla,
        label: &'static str,
        highlighted: bool,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
        on_tap: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(10.0))
            .py(px(7.5))
            .rounded(px(7.5))
            .when(highlighted, |d| {
                d.bg(pal.accent_soft)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent)
            })
            .when(!highlighted, |d| {
                d.text_color(pal.ink_primary)
                    .hover(|s| s.bg(pal.surface_hover))
            })
            .flex()
            .items_center()
            .gap(px(8.5))
            .text_size(ts.caption)
            .on_click(cx.listener(move |this, _, win, cx| on_tap(this, win, cx)))
            .child(vec_icon(icon, 13.5, icon_color))
            .child(label)
    }

    /// 全屏暗场退场谢幕帷幕（全中文 · 大气利落）
    pub(crate) fn render_powerdown_curtain(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self
            .snapshot
            .folio_cards
            .iter()
            .filter(|c| !c.table_ref.is_external)
            .count();
        let ret_len = px(26.0);

        div()
            .id("powerdown-curtain-root")
            .occlude()
            .absolute()
            .inset_0()
            .bg(pal.scrim_strong())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .top(px(32.0))
                    .left(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .top(px(32.0))
                    .right(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_t_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.0))
                    .left(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_l_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.0))
                    .right(px(36.0))
                    .w(ret_len)
                    .h(ret_len)
                    .border_b_1()
                    .border_r_1()
                    .border_color(pal.border_strong),
            )
            .child(
                div()
                    .w(px(520.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(26.0))
                    .child(
                        div()
                            .size(px(54.0))
                            .rounded(px(15.0))
                            .bg(pal.amber_soft)
                            .border_1()
                            .border_color(pal.amber_warn)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(vec_icon(IconName::Power, 22.0, pal.amber_warn)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(ts.caption)
                                    .text_color(pal.amber_warn)
                                    .child(format!("内存工作台中尚有 {} 张未落盘的数据表", count)),
                            )
                            .child(
                                div()
                                    .text_size(ts.hero_xl)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.ink_primary)
                                    .child("结束本次内存会话"),
                            ),
                    )
                    .child(div().w(px(150.0)).h(px(1.0)).bg(pal.border_strong))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .id("save-before-exit-btn")
                                    .cursor_pointer()
                                    .px(px(20.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.accent)
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.pick_and_save_memory_db(true, win, cx);
                                    }))
                                    .child(vec_icon(IconName::Save, 14.5, pal.accent_fg))
                                    .child("落盘保存"),
                            )
                            .child(
                                div()
                                    .id("wipe-and-exit-btn")
                                    .cursor_pointer()
                                    .px(px(20.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.cinnabar_soft)
                                    .border_1()
                                    .border_color(pal.cinnabar_danger)
                                    .hover(|s| s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(ts.body)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.cinnabar_danger)
                                    .on_click(cx.listener(|this, _, win, _cx| {
                                        *this.allow_immediate_close.lock() = true;
                                        this.kernel.shutdown_graceful();
                                        win.remove_window();
                                    }))
                                    .child("销毁并退出"),
                            )
                            .child(
                                div()
                                    .id("stay-btn")
                                    .cursor_pointer()
                                    .px(px(18.0))
                                    .py(px(10.0))
                                    .rounded(px(9.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .hover(|s| {
                                        s.border_color(pal.border_strong)
                                            .bg(pal.surface_hover)
                                            .text_color(pal.ink_primary)
                                    })
                                    .text_size(ts.body)
                                    .text_color(pal.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_confirm_open = false;
                                        cx.notify();
                                    }))
                                    .child("返回继续"),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod omni_at_tests {
    use super::find_active_at_mention;

    #[test]
    fn at_mention_is_cursor_aware_and_ignores_emails() {
        // 邮箱中间的 @ 绝不误触发补全
        let email = "发邮件给 test@example.com 请核查";
        assert_eq!(find_active_at_mention(email, "发邮件给 test@ex".len()), None);

        // 句子中间插入 @ 精准返回字节锚点，不干扰光标后文
        let mid = "对比 @bt 和去年补贴差异";
        let caret = "对比 @bt".len();
        assert_eq!(find_active_at_mention(mid, caret), Some(("对比 ".len(), "bt".to_string())));

        // 中文标点后紧跟 @ 正常触发
        let cn_punct = "核查，@补贴";
        assert_eq!(
            find_active_at_mention(cn_punct, cn_punct.len()),
            Some(("核查，".len(), "补贴".to_string()))
        );

        // 光标后有空格时已结束该引用
        let done = "统计 @补贴表 总额";
        assert_eq!(find_active_at_mention(done, done.len()), None);
    }
}
