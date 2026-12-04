use aurry_proto::{
    CompletionKind, FolioTableCard, ProceduralSkill, ReasoningEffort, SchemaCompletionItem,
    SpatialStage, TableRef, WorkbenchAction, format_token_count_short,
};
use aurry_storage::cn_format::{format_warm_time, matches_pinyin_query};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::agent_view::reasoning_effort_color;
use crate::palette::{InkPalette, TypeScale};
use crate::ui_kit::{mono_font_family, security_posture_visual, tabular_nums, vec_icon};
use crate::workspace::{AurryWorkspace, ControlSection};

/// 从 Omni 输入文本尾部提取正在键入的 `@` 引用查询 `(at_byte_pos, tail_query)`
pub(crate) fn extract_omni_at_query(raw: &str) -> Option<(usize, String)> {
    raw.rfind('@').and_then(|pos| {
        let tail = &raw[pos + 1..];
        if tail.contains(char::is_whitespace) {
            None
        } else {
            Some((pos, tail.to_string()))
        }
    })
}

/// 提取顶部斜杠 `/` 命令或配方查询（不含空白、且当前不在 `@` 引用中）
pub(crate) fn extract_omni_slash_query(raw: &str) -> Option<String> {
    if extract_omni_at_query(raw).is_none()
        && raw.starts_with('/')
        && !raw.contains(char::is_whitespace)
    {
        Some(raw[1..].to_lowercase())
    } else {
        None
    }
}

/// 统一计算 `/` 斜杠浮窗候选项（渲染与键盘回车/Tab 共享同一真相源）
/// 返回 `(trigger, preview_desc, badge_kind: 0=内置, 1=AI口令, 2=PY配方)`
pub(crate) fn match_slash_candidates(
    skills: &[ProceduralSkill],
    query: &str,
) -> Vec<(String, String, u8)> {
    let q = query.trim().to_lowercase();
    let mut entries: Vec<(String, String, u8)> = skills
        .iter()
        .map(|s| {
            let is_py = s.kind == aurry_proto::SkillKind::PythonRecipe;
            let preview = if is_py {
                s.description.clone()
            } else {
                s.prompt_template.clone()
            };
            (s.trigger.clone(), preview, if is_py { 2 } else { 1 })
        })
        .collect();
    entries.extend([
        ("/new".to_string(), "开启全新 AI 对话".to_string(), 0),
        ("/import".to_string(), "导入本地表格或文件夹".to_string(), 0),
        ("/paste".to_string(), "从剪贴板粘贴建表".to_string(), 0),
        ("/demo".to_string(), "载入中文示例数据集".to_string(), 0),
        ("/dark".to_string(), "切换至深空黑曜主题".to_string(), 0),
        ("/light".to_string(), "切换至极地钛白主题".to_string(), 0),
    ]);
    entries
        .into_iter()
        .filter(|(trig, desc, _)| {
            q.is_empty()
                || trig.to_lowercase().contains(&q)
                || desc.to_lowercase().contains(&q)
        })
        .take(8)
        .collect()
}

/// 统一计算 `@` 拼音/表列浮窗候选项（渲染与键盘回车/Tab 共享同一真相源）
pub(crate) fn match_at_candidates(
    completions: &[SchemaCompletionItem],
    query: &str,
) -> Vec<SchemaCompletionItem> {
    completions
        .iter()
        .filter(|c| {
            matches_pinyin_query(
                &c.display_name,
                &c.pinyin_initials,
                &c.pinyin_full,
                query,
            )
        })
        .take(7)
        .cloned()
        .collect()
}

/// 构造 `@` 补全后的新输入框文本（SQL 上下文插入转义标识符，自然语言上下文插入 `@显示名 `）
pub(crate) fn format_at_completion_text(
    raw: &str,
    at_byte_pos: usize,
    item: &SchemaCompletionItem,
) -> String {
    let prefix_keep = &raw[..at_byte_pos.min(raw.len())];
    let lower_prefix = prefix_keep.to_ascii_lowercase();
    let is_sql_mode = ["select ", "update ", "delete ", "from ", "where ", "join "]
        .iter()
        .any(|kw| lower_prefix.contains(kw));
    let replacement = if is_sql_mode {
        item.insert_sql.clone()
    } else {
        format!("@{}", item.display_name)
    };
    format!("{}{} ", prefix_keep, replacement)
}

/// 识别独立 `@表名` 直达表指令（如在库表/表格视图直接敲 `@员工绩效表` 回车秒跳，无需独立全局命令面板）
pub(crate) fn resolve_standalone_table_jump(
    trimmed: &str,
    cards: &[FolioTableCard],
) -> Option<TableRef> {
    let target = trimmed.strip_prefix('@')?.trim();
    if target.is_empty() || target.contains(char::is_whitespace) {
        return None;
    }
    cards
        .iter()
        .find(|c| {
            c.table_ref.name.eq_ignore_ascii_case(target)
                || format!("{}.{}", c.table_ref.schema, c.table_ref.name)
                    .eq_ignore_ascii_case(target)
        })
        .map(|c| c.table_ref.clone())
}

impl AurryWorkspace {
    /// 记录已发送的自然语言/斜杠历史（相邻去重，上限 40 条，并清空游标草稿）
    pub(crate) fn record_omni_prompt_history(&mut self, prompt: &str) {
        let p = prompt.trim();
        if p.is_empty() {
            return;
        }
        if self.agent.prompt_history.last().map(|s| s.as_str()) != Some(p) {
            self.agent.prompt_history.push(p.to_string());
            if self.agent.prompt_history.len() > 40 {
                let drop_n = self.agent.prompt_history.len() - 40;
                self.agent.prompt_history.drain(0..drop_n);
            }
        }
        self.agent.prompt_history_idx = None;
        self.agent.prompt_history_draft.clear();
    }

    /// 统一回车提交处理器：优先消费 `/` 浮窗执行与 `@` 浮窗补全，支持独立 `@表名` 秒跳，最后再走常规提交
    pub(crate) fn handle_omni_enter_submit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.omni_input.read(cx).value().to_string();
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return;
        }

        // 1. `/` 斜杠雷达激活且有命中：直接执行高亮指令，绝不把半截 `/im` 发给大模型
        if let Some(sq) = extract_omni_slash_query(&raw) {
            let matched = match_slash_candidates(&self.snapshot.procedural_skills, &sq);
            if !matched.is_empty() {
                let idx = self.agent.omni_popup_selected.min(matched.len() - 1);
                let trig = matched[idx].0.clone();
                self.agent.omni_popup_selected = 0;
                self.omni_input.update(cx, |s, cx| s.set_value("", window, cx));
                self.record_omni_prompt_history(&trig);
                self.handle_omni_submit(&trig, window, cx);
                return;
            }
        }

        // 2. `@` 引用雷达激活且有命中：回车原地补全所选表/列并附空格，让用户无缝续写或二次回车直达
        if let Some((at_pos, aq)) = extract_omni_at_query(&raw) {
            let matches = match_at_candidates(&self.snapshot.completions, &aq);
            if !matches.is_empty() {
                let idx = self.agent.omni_popup_selected.min(matches.len() - 1);
                let next_text = format_at_completion_text(&raw, at_pos, &matches[idx]);
                self.agent.omni_popup_selected = 0;
                self.omni_input.update(cx, |st, cx| {
                    st.set_value(next_text, window, cx);
                    st.focus(window, cx);
                });
                cx.notify();
                return;
            }
        }

        // 3. 非沉浸页独立 `@表名` 秒跳该数据表（零成本接管高频找表场景）
        if self.snapshot.stage != SpatialStage::AgentSpace
            && let Some(tref) = resolve_standalone_table_jump(&trimmed, &self.snapshot.folio_cards)
        {
            let name = tref.name.clone();
            self.agent.omni_popup_selected = 0;
            self.omni_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.open_table_from_folio(tref, window, cx);
            self.show_ephemeral_toast(format!("已打开数据表「{}」", name), cx);
            return;
        }

        // 4. 常规自然语言 / SQL / `/口令` 提交
        self.agent.omni_popup_selected = 0;
        self.omni_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.record_omni_prompt_history(&trimmed);
        self.handle_omni_submit(&trimmed, window, cx);
    }

    /// 捕获 Omni 输入区键盘事件：`/` 与 `@` 浮窗 ↑/↓ 选行 + Tab 补全，以及空态 ↑/↓ 历史提问回溯
    pub(crate) fn handle_omni_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        if mods.control || mods.platform || mods.alt {
            return;
        }
        let key = ev.keystroke.key.as_str();
        let raw = self.omni_input.read(cx).value().to_string();

        // A. `/` 浮窗键盘导航与 Tab 续写
        if let Some(sq) = extract_omni_slash_query(&raw) {
            let matched = match_slash_candidates(&self.snapshot.procedural_skills, &sq);
            if !matched.is_empty() {
                let len = matched.len();
                match key {
                    "up" => {
                        self.agent.omni_popup_selected =
                            if self.agent.omni_popup_selected == 0 {
                                len - 1
                            } else {
                                self.agent.omni_popup_selected - 1
                            };
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "down" => {
                        self.agent.omni_popup_selected =
                            (self.agent.omni_popup_selected + 1) % len;
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let idx = self.agent.omni_popup_selected.min(len - 1);
                        let next_text = format!("{} ", matched[idx].0);
                        self.agent.omni_popup_selected = 0;
                        self.omni_input.update(cx, |st, cx| {
                            st.set_value(next_text, window, cx);
                            st.focus(window, cx);
                        });
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    _ => {}
                }
            }
        }

        // B. `@` 引用浮窗键盘导航与 Tab 补全
        if let Some((at_pos, aq)) = extract_omni_at_query(&raw) {
            let matches = match_at_candidates(&self.snapshot.completions, &aq);
            if !matches.is_empty() {
                let len = matches.len();
                match key {
                    "up" => {
                        self.agent.omni_popup_selected =
                            if self.agent.omni_popup_selected == 0 {
                                len - 1
                            } else {
                                self.agent.omni_popup_selected - 1
                            };
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "down" => {
                        self.agent.omni_popup_selected =
                            (self.agent.omni_popup_selected + 1) % len;
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    "tab" => {
                        let idx = self.agent.omni_popup_selected.min(len - 1);
                        let next_text = format_at_completion_text(&raw, at_pos, &matches[idx]);
                        self.agent.omni_popup_selected = 0;
                        self.omni_input.update(cx, |st, cx| {
                            st.set_value(next_text, window, cx);
                            st.focus(window, cx);
                        });
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    _ => {}
                }
            }
        }

        // C. 空输入或历史浏览态：↑ / ↓ 无损回溯历史提问（底部自动还原未发送草稿）
        if key == "up"
            && (raw.is_empty() || self.agent.prompt_history_idx.is_some())
            && !self.agent.prompt_history.is_empty()
        {
            let next_idx = match self.agent.prompt_history_idx {
                None => {
                    self.agent.prompt_history_draft = raw;
                    self.agent.prompt_history.len() - 1
                }
                Some(cur) => cur.saturating_sub(1),
            };
            self.agent.prompt_history_idx = Some(next_idx);
            let txt = self.agent.prompt_history[next_idx].clone();
            self.omni_input.update(cx, |st, cx| {
                st.set_value(txt, window, cx);
                st.focus(window, cx);
            });
            cx.stop_propagation();
            cx.notify();
        } else if key == "down"
            && let Some(cur) = self.agent.prompt_history_idx
        {
            if cur + 1 < self.agent.prompt_history.len() {
                let next_idx = cur + 1;
                self.agent.prompt_history_idx = Some(next_idx);
                let txt = self.agent.prompt_history[next_idx].clone();
                self.omni_input.update(cx, |st, cx| {
                    st.set_value(txt, window, cx);
                    st.focus(window, cx);
                });
            } else {
                self.agent.prompt_history_idx = None;
                let draft = std::mem::take(&mut self.agent.prompt_history_draft);
                self.omni_input.update(cx, |st, cx| {
                    st.set_value(draft, window, cx);
                    st.focus(window, cx);
                });
            }
            cx.stop_propagation();
            cx.notify();
        }
    }
    /// 全空间统一右上角：极净单色工具簇（进行中重算停止条 + 智能助手直达键 ⌘J + 无框偏好设置图标）
    pub(crate) fn render_top_utility_cluster(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, sec_dot_color) =
            security_posture_visual(self.snapshot.settings.security_posture, pal);
        let in_control = self.snapshot.stage == SpatialStage::Control;
        let in_agent = self.snapshot.stage == SpatialStage::AgentSpace;
        let ai_busy = self.is_active_session_running()
            || self.background_running_count() > 0
            || self.background_pending_interaction_count() > 0;

        let active_op = self
            .tasks
            .active_heavy_op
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
                    Some(("DuckDB 计算中…".to_string(), String::new()))
                } else {
                    None
                }
            });

        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .when_some(active_op, |el, (label, dur)| {
                el.child(
                    div()
                        .id("active-heavy-op-pill")
                        .h(px(26.0))
                        .pl(px(9.0))
                        .pr(px(4.0))
                        .rounded(px(6.0))
                        .bg(pal.surface_subtle)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().size(px(5.5)).rounded_full().bg(pal.accent))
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
                                .px(px(6.5))
                                .rounded(px(4.5))
                                .bg(pal.cinnabar_soft)
                                .hover(|s| {
                                    s.bg(pal.cinnabar_danger).text_color(pal.cinnabar_fg)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.cinnabar_danger)
                                .tooltip(|w, cx| {
                                    Tooltip::new("中断正在执行的 DuckDB 计算或导出").build(w, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_heavy_op(cx);
                                }))
                                .child("停止"),
                        ),
                )
            })
            // 极净无框「智能助手」直达入口（非对话页常驻顶栏，彻底替代底部遮挡悬浮框）
            .when(!in_agent, |el| {
                let tip = if cfg!(target_os = "macos") {
                    "打开智能助手 (⌘J / ⌘K)"
                } else {
                    "打开智能助手 (Ctrl+J / Ctrl+K)"
                };
                el.child(
                    div()
                        .id("top-open-agent-btn")
                        .cursor_pointer()
                        .h(px(26.0))
                        .px(px(8.5))
                        .rounded(px(6.0))
                        .bg(if ai_busy {
                            pal.accent_soft
                        } else {
                            Hsla::transparent_black()
                        })
                        .hover(|s| s.bg(pal.surface_hover).text_color(pal.ink_primary))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(ts.micro)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if ai_busy {
                            pal.accent
                        } else {
                            pal.ink_secondary
                        })
                        .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                        .on_click(cx.listener(|this, _, win, cx| {
                            this.toggle_immersive_agent_mode(win, cx);
                        }))
                        .child(vec_icon(
                            IconName::Sparkles,
                            12.5,
                            if ai_busy { pal.accent } else { pal.ink_secondary },
                        ))
                        .child(if ai_busy { "助手 · 运行中" } else { "助手" }),
                )
            })
            // 极净无框单色偏好设置图标（附 4.5px 低饱和安全姿态微点）
            .child(
                div()
                    .id("top-prefs-icon-btn")
                    .cursor_pointer()
                    .h(px(26.0))
                    .px(px(7.5))
                    .rounded(px(6.0))
                    .bg(if in_control {
                        pal.surface_subtle
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .tooltip(|w, cx| Tooltip::new("偏好设置 (⌘,)").build(w, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_preferences_stage(window, cx);
                    }))
                    .child(vec_icon(
                        IconName::SlidersHorizontal,
                        13.0,
                        if in_control {
                            pal.accent
                        } else {
                            pal.ink_secondary
                        },
                    ))
                    .child(div().size(px(4.5)).rounded_full().bg(sec_dot_color)),
            )
    }

    /// 非对话页使用的极简无侵入瞬态轻提示（仅 status_toast 非空时渲染，平时 0px 占位）
    pub(crate) fn render_ephemeral_toast_overlay(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Div {
        let msg = self.status_toast.clone().unwrap_or_default();
        div()
            .absolute()
            .bottom(px(18.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("global-ephemeral-toast")
                    .occlude()
                    .cursor_pointer()
                    .max_w(px(520.0))
                    .px(px(12.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(pal.surface_elevated)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(pal.popover_shadow())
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
                    .child(div().size(px(5.0)).rounded_full().bg(pal.accent))
                    .child(div().overflow_hidden().child(msg))
                    .child(vec_icon(IconName::X, 11.0, pal.ink_faint)),
            )
    }

    /// 独立沉浸式 AI 对话空间底部的 Claude Desktop × Linear 极净居中双行写作舱
    /// 支持 `/` 与 `@` 完整键盘选行补全、`↑`/`↓` 历史回溯、思考深度与模型引擎随手切换
    pub(crate) fn render_floating_agent_hud(
        &self,
        pal: InkPalette,
        ts: TypeScale,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let raw_val = self.omni_input.read(cx).value().to_string();
        let has_input = !raw_val.trim().is_empty();
        let at_query = extract_omni_at_query(&raw_val);
        let slash_query = extract_omni_slash_query(&raw_val);
        let is_streaming = self.is_active_session_running();
        let capsule_width = px(760.0);
        let popup_selected = self.agent.omni_popup_selected;

        div()
            .absolute()
            .bottom(px(20.0))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, win, cx| {
                this.handle_omni_key_down(ev, win, cx);
            }))
            // 1. 瞬态中文轻回执微标
            .when_some(self.status_toast.clone(), |el, msg| {
                el.child(
                    div()
                        .id("hud-ephemeral-toast")
                        .occlude()
                        .cursor_pointer()
                        .max_w(px(520.0))
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(pal.surface_elevated)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.border_strong)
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
                        .child(div().size(px(5.0)).rounded_full().bg(pal.accent))
                        .child(div().overflow_hidden().child(msg))
                        .child(vec_icon(IconName::X, 11.0, pal.ink_faint)),
                )
            })
            // 2. `/` 斜杠指令与个人配方浮窗（支持 ↑↓ 选行 + 回车执行 + Tab 续写）
            .when_some(slash_query, |el, q_str| {
                let matched = match_slash_candidates(&self.snapshot.procedural_skills, &q_str);
                if matched.is_empty() {
                    return el;
                }
                let active_row = popup_selected.min(matched.len() - 1);
                el.child(
                    div()
                        .id("scifi-slash-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(12.0))
                        .bg(pal.surface_elevated)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.border_strong)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(6.0))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(10.5))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child("指令与配方"),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_faint)
                                        .child("↑↓ 选行 · 回车执行 · Tab 续写"),
                                ),
                        )
                        .child(
                            div()
                                .p(px(5.0))
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .children(matched.into_iter().enumerate().map(
                                    |(i, (trig, desc, badge_kind))| {
                                        let is_sel = i == active_row;
                                        let trig_run = trig.clone();
                                        let badge_txt = match badge_kind {
                                            2 => "PY 配方",
                                            1 => "口令",
                                            _ => "内置",
                                        };
                                        div()
                                            .id(("slash-radar-item", i))
                                            .cursor_pointer()
                                            .px(px(9.0))
                                            .py(px(6.0))
                                            .rounded(px(7.0))
                                            .bg(if is_sel {
                                                pal.surface_hover
                                            } else {
                                                Hsla::transparent_black()
                                            })
                                            .hover(|s| s.bg(pal.surface_hover))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.0))
                                            .on_click(cx.listener(move |this, _, win, cx| {
                                                this.agent.omni_popup_selected = 0;
                                                this.omni_input.update(cx, |st, cx| {
                                                    st.set_value("", win, cx);
                                                });
                                                this.record_omni_prompt_history(&trig_run);
                                                this.handle_omni_submit(&trig_run, win, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .px(px(5.0))
                                                            .py(px(1.0))
                                                            .rounded(px(4.0))
                                                            .bg(pal.surface_subtle)
                                                            .text_size(px(9.5))
                                                            .text_color(pal.ink_muted)
                                                            .child(badge_txt),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(mono_font_family())
                                                            .text_size(ts.caption)
                                                            .font_weight(FontWeight::MEDIUM)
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
                                                            .max_w(px(340.0))
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .text_ellipsis()
                                                            .text_size(ts.micro)
                                                            .text_color(pal.ink_muted)
                                                            .child(desc),
                                                    )
                                                    .when(is_sel, |d| {
                                                        d.child(
                                                            div()
                                                                .px(px(5.0))
                                                                .py(px(1.0))
                                                                .rounded(px(4.0))
                                                                .bg(pal.surface)
                                                                .border_1()
                                                                .border_color(pal.border)
                                                                .font_family(mono_font_family())
                                                                .text_size(px(9.5))
                                                                .text_color(pal.ink_secondary)
                                                                .child("↵"),
                                                        )
                                                    }),
                                            )
                                    },
                                )),
                        ),
                )
            })
            // 3. `@` 表与字段拼音引用浮窗（支持 ↑↓ 选行 + Tab/回车 补全）
            .when_some(at_query, |el, (at_byte_pos, q_str)| {
                let matches = match_at_candidates(&self.snapshot.completions, &q_str);
                if matches.is_empty() {
                    return el;
                }
                let active_row = popup_selected.min(matches.len() - 1);

                el.child(
                    div()
                        .id("scifi-at-radar-panel")
                        .occlude()
                        .w(capsule_width)
                        .rounded(px(12.0))
                        .bg(pal.surface_elevated)
                        .shadow(pal.popover_shadow())
                        .border_1()
                        .border_color(pal.border_strong)
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(6.0))
                                .border_b_1()
                                .border_color(pal.hairline)
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(10.5))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.ink_secondary)
                                        .child(if q_str.is_empty() {
                                            "引用数据表与字段（支持拼音首字母）".to_string()
                                        } else {
                                            format!("匹配 @{}（{} 项）", q_str, matches.len())
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(pal.ink_faint)
                                        .child("↑↓ 选行 · Tab/回车 补全"),
                                ),
                        )
                        .child(
                            div()
                                .p(px(5.0))
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .children(matches.into_iter().enumerate().map(|(i, item)| {
                                    let is_sel = i == active_row;
                                    let (icon, kind_tag) = match item.kind {
                                        CompletionKind::Table => (IconName::Table2, "表"),
                                        CompletionKind::Column => (IconName::Columns3, "列"),
                                        CompletionKind::Schema => (IconName::Layers, "区"),
                                    };
                                    let next_text =
                                        format_at_completion_text(&raw_val, at_byte_pos, &item);

                                    div()
                                        .id(("scifi-at-item", i))
                                        .cursor_pointer()
                                        .px(px(9.0))
                                        .py(px(6.0))
                                        .rounded(px(7.0))
                                        .bg(if is_sel {
                                            pal.surface_hover
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .hover(|s| s.bg(pal.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            this.agent.omni_popup_selected = 0;
                                            this.omni_input.update(cx, |st, cx| {
                                                st.set_value(next_text.clone(), win, cx);
                                                st.focus(win, cx);
                                            });
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .px(px(4.5))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(pal.surface_subtle)
                                                        .text_size(px(9.5))
                                                        .text_color(pal.ink_muted)
                                                        .child(kind_tag),
                                                )
                                                .child(vec_icon(icon, 12.5, pal.ink_muted))
                                                .child(
                                                    div()
                                                        .text_size(ts.caption)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.ink_primary)
                                                        .child(item.display_name),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(mono_font_family())
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_faint)
                                                        .child(format!("@{}", item.pinyin_initials)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .text_size(ts.micro)
                                                        .text_color(pal.ink_muted)
                                                        .child(item.context_hint),
                                                )
                                                .when(is_sel, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(5.0))
                                                            .py(px(1.0))
                                                            .rounded(px(4.0))
                                                            .bg(pal.surface)
                                                            .border_1()
                                                            .border_color(pal.border)
                                                            .font_family(mono_font_family())
                                                            .text_size(px(9.5))
                                                            .text_color(pal.ink_secondary)
                                                            .child("Tab"),
                                                    )
                                                }),
                                        )
                                })),
                        ),
                )
            })
            // 4. 极净双行建筑感写作舱本体
            .child(self.render_immersive_composer_surface(
                capsule_width,
                has_input,
                is_streaming,
                pal,
                ts,
                cx,
            ))
    }

    /// 沉浸式对话底部的 Claude Desktop × Linear 极净双行写作舱（零彩色顶线、零外发光）
    fn render_immersive_composer_surface(
        &self,
        width: Pixels,
        has_input: bool,
        is_streaming: bool,
        pal: InkPalette,
        _ts: TypeScale,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let llm_cfg = &self.snapshot.settings.llm_config;
        let effort = llm_cfg.reasoning_effort;
        let effort_col = reasoning_effort_color(effort, pal);
        let ctx_tag = format_token_count_short(llm_cfg.effective_context_window());
        let model_label = format!("{} · {}", llm_cfg.model, ctx_tag);
        let (sec_label, sec_dot_col) =
            security_posture_visual(self.snapshot.settings.security_posture, pal);
        let focused_tbl_name = self.snapshot.focused_table.as_ref().map(|t| t.name.clone());
        let model_open = self.agent.agent_model_menu_open;

        div()
            .id("aurry-immersive-composer")
            .occlude()
            .w(width)
            .rounded(px(14.0))
            .bg(pal.surface_elevated)
            .shadow(pal.card_hover_shadow())
            .border_1()
            .border_color(if has_input || is_streaming {
                pal.border_strong
            } else {
                pal.border
            })
            .overflow_hidden()
            .relative()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            // 上层：宽裕无框写作区
            .child(
                div()
                    .w_full()
                    .min_h(px(46.0))
                    .px(px(16.0))
                    .pt(px(12.0))
                    .pb(px(6.0))
                    .text_color(pal.ink_primary)
                    .child(
                        Textarea::new(&self.omni_input)
                            .appearance(false)
                            .bordered(false),
                    ),
            )
            // 下层：静默工具与模型控制轨
            .child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.5))
                    .border_t_1()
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
                            .gap(px(4.0))
                            .child(self.render_omni_insert_trigger(
                                "hud-at-trigger",
                                IconName::AtSign,
                                "@",
                                "引用数据表或字段 (@)",
                                pal,
                                cx,
                            ))
                            .child(self.render_omni_insert_trigger(
                                "hud-slash-trigger",
                                IconName::Sparkles,
                                "/",
                                "调用个人配方或斜杠指令 (/)",
                                pal,
                                cx,
                            ))
                            .child(div().mx(px(3.0)).w(px(1.0)).h(px(12.0)).bg(pal.hairline))
                            .child(
                                div()
                                    .id("composer-airlock-badge")
                                    .cursor_pointer()
                                    .h(px(24.0))
                                    .px(px(7.5))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(11.0))
                                    .text_color(pal.ink_muted)
                                    .tooltip(|w, cx| {
                                        Tooltip::new("当前数据空气锁防护姿态 · 点击进入隐私与脱敏设置")
                                            .build(w, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.open_preferences_section(
                                            ControlSection::Security,
                                            win,
                                            cx,
                                        );
                                    }))
                                    .child(div().size(px(5.0)).rounded_full().bg(sec_dot_col))
                                    .child(sec_label),
                            )
                            .when_some(focused_tbl_name, |d, tbl| {
                                d.child(
                                    div()
                                        .max_w(px(140.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .px(px(4.0))
                                        .text_size(px(10.5))
                                        .text_color(pal.ink_faint)
                                        .child(format!("· @{}", tbl)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("composer-reasoning-pill")
                                    .cursor_pointer()
                                    .h(px(25.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if effort == ReasoningEffort::Off {
                                        pal.ink_muted
                                    } else {
                                        effort_col
                                    })
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(format!(
                                            "思考深度：{} · 点击切换（关闭 → 轻量 → 均衡 → 深度）",
                                            effort.label_cn()
                                        ))
                                        .build(w, cx)
                                    })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let mut cfg = this.snapshot.settings.llm_config.clone();
                                        let next = cfg.reasoning_effort.cycle_next();
                                        cfg.reasoning_effort = next;
                                        this.apply_action(
                                            WorkbenchAction::UpdateLlmConfig {
                                                config: cfg,
                                                api_key: None,
                                            },
                                            "用户",
                                            win,
                                            cx,
                                        );
                                        this.show_ephemeral_toast(
                                            format!("思考深度已切换为「{}」", next.label_cn()),
                                            cx,
                                        );
                                    }))
                                    .child(vec_icon(
                                        IconName::Sparkles,
                                        11.0,
                                        if effort == ReasoningEffort::Off {
                                            pal.ink_faint
                                        } else {
                                            effort_col
                                        },
                                    ))
                                    .child(format!("思考·{}", effort.label_cn())),
                            )
                            .child(
                                div()
                                    .id("composer-model-pill")
                                    .cursor_pointer()
                                    .h(px(25.0))
                                    .max_w(px(220.0))
                                    .px(px(8.5))
                                    .rounded(px(6.0))
                                    .bg(if model_open {
                                        pal.surface_subtle
                                    } else {
                                        Hsla::transparent_black()
                                    })
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(11.0))
                                    .text_color(pal.ink_secondary)
                                    .tooltip(|w, cx| {
                                        Tooltip::new("切换推理模型或探测可用模型列表").build(w, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.agent.agent_model_menu_open =
                                            !this.agent.agent_model_menu_open;
                                        this.agent.agent_session_menu_open = false;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(5.0))
                                            .rounded_full()
                                            .bg(if is_streaming { pal.accent } else { pal.jade_ok }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(model_label),
                                    )
                                    .child(vec_icon(IconName::ChevronUp, 10.5, pal.ink_faint)),
                            )
                            .child(self.render_omni_send_or_stop_btn(
                                has_input,
                                is_streaming,
                                pal,
                                cx,
                            )),
                    ),
            )
    }

    /// 通用极简无框 `@` / `/` 快捷插入触发钮
    fn render_omni_insert_trigger(
        &self,
        id: &'static str,
        icon: IconName,
        token: &'static str,
        tip: &'static str,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .size(px(26.0))
            .rounded(px(6.0))
            .hover(|s| s.bg(pal.surface_hover))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
            .on_click(cx.listener(move |this, _, win, cx| {
                let cur = this.omni_input.read(cx).value().to_string();
                let next = if token == "/" {
                    if cur.trim().is_empty() {
                        "/".to_string()
                    } else if cur.starts_with('/') {
                        cur
                    } else {
                        format!("/{}", cur)
                    }
                } else if cur.ends_with('@') {
                    cur
                } else {
                    format!("{}@", cur)
                };
                this.agent.omni_popup_selected = 0;
                this.omni_input.update(cx, |st, cx| {
                    st.set_value(next, win, cx);
                    st.focus(win, cx);
                });
                cx.notify();
            }))
            .child(vec_icon(icon, 12.5, pal.ink_muted))
    }

    /// 统一圆形发送 / 停止流式推理主按钮
    fn render_omni_send_or_stop_btn(
        &self,
        has_input: bool,
        is_streaming: bool,
        pal: InkPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if is_streaming {
            div()
                .id("hud-stop-stream-btn")
                .cursor_pointer()
                .size(px(28.0))
                .rounded_full()
                .bg(pal.cinnabar_soft)
                .border_1()
                .border_color(pal.cinnabar_danger)
                .hover(|s| s.opacity(0.85))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(|w, cx| Tooltip::new("停止生成").build(w, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.stop_active_agent_stream(cx);
                }))
                .child(
                    div()
                        .size(px(9.0))
                        .rounded(px(2.0))
                        .bg(pal.cinnabar_danger),
                )
                .into_any_element()
        } else {
            div()
                .id("hud-send-btn")
                .cursor_pointer()
                .size(px(28.0))
                .rounded_full()
                .bg(if has_input {
                    pal.accent
                } else {
                    pal.surface_subtle
                })
                .hover(|s| s.opacity(0.9))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(|w, cx| Tooltip::new("发送 (回车 · Shift+回车换行)").build(w, cx))
                .on_click(cx.listener(|this, _, win, cx| {
                    this.handle_omni_enter_submit(win, cx);
                }))
                .child(vec_icon(
                    IconName::ArrowUp,
                    13.5,
                    if has_input {
                        pal.accent_fg
                    } else {
                        pal.ink_faint
                    },
                ))
                .into_any_element()
        }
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
                    .left(px(86.0))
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
mod tests {
    use aurry_proto::{
        CompletionKind, FolioTableCard, ProceduralSkill, SchemaCompletionItem, SkillKind, TableRef,
    };

    use super::{
        extract_omni_at_query, extract_omni_slash_query, format_at_completion_text,
        match_slash_candidates, resolve_standalone_table_jump,
    };

    #[test]
    fn omni_query_extractors_distinguish_at_and_slash_modes() {
        assert_eq!(extract_omni_at_query("分析 @yg"), Some((7, "yg".to_string())));
        assert_eq!(extract_omni_at_query("分析 @员工表 按部门"), None);
        assert_eq!(extract_omni_slash_query("/im"), Some("im".to_string()));
        assert_eq!(extract_omni_slash_query("/import 文件"), None);
        assert_eq!(extract_omni_slash_query("@员工"), None);
    }

    #[test]
    fn slash_candidates_include_builtin_new_and_custom_skills() {
        let skills = vec![ProceduralSkill {
            id: 1,
            trigger: "/周报".to_string(),
            description: "自动生成周度经营汇总".to_string(),
            prompt_template: "print(1)".to_string(),
            kind: SkillKind::PythonRecipe,
            created_ts: 0,
        }];
        let all = match_slash_candidates(&skills, "");
        assert!(all.iter().any(|(t, _, k)| t == "/周报" && *k == 2));
        assert!(all.iter().any(|(t, _, k)| t == "/new" && *k == 0));

        let filtered = match_slash_candidates(&skills, "imp");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "/import");
    }

    #[test]
    fn at_completion_formats_natural_and_sql_modes_and_resolves_table_jump() {
        let item = SchemaCompletionItem {
            kind: CompletionKind::Table,
            display_name: "员工绩效表".to_string(),
            insert_sql: "\"员工绩效表\"".to_string(),
            pinyin_initials: "ygjxb".to_string(),
            pinyin_full: "yuangongjixiaobiao".to_string(),
            context_hint: "1200 行".to_string(),
        };
        assert_eq!(
            format_at_completion_text("请分析 @yg", 10, &item),
            "请分析 @员工绩效表 "
        );
        assert_eq!(
            format_at_completion_text("SELECT * FROM @yg", 14, &item),
            "SELECT * FROM \"员工绩效表\" "
        );

        let card = FolioTableCard {
            table_ref: TableRef {
                catalog: "memory".to_string(),
                schema: "main".to_string(),
                name: "员工绩效表".to_string(),
                is_view: false,
                is_external: false,
            },
            row_count: 1200,
            column_count: 8,
            numeric_col_count: 4,
            temporal_col_count: 1,
            text_col_count: 3,
            has_secret_columns: true,
            preview_headers: Vec::new(),
            preview_types: Vec::new(),
            preview_numeric: Vec::new(),
            preview_secret: Vec::new(),
            preview_rows: Vec::new(),
            provenance: None,
            columns: Vec::new(),
            is_pinned: false,
            user_note: None,
        };
        assert_eq!(
            resolve_standalone_table_jump("@员工绩效表", &[card.clone()])
                .map(|t| t.name),
            Some("员工绩效表".to_string())
        );
        assert_eq!(
            resolve_standalone_table_jump("@main.员工绩效表", &[card.clone()])
                .map(|t| t.name),
            Some("员工绩效表".to_string())
        );
        assert!(resolve_standalone_table_jump("@员工绩效表 统计总薪资", &[card]).is_none());
    }
}
