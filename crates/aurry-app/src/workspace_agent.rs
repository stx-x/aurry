//! 工作区 · 智能助手多会话持久化、流式推理调度、0 Token JS 配方与底部指令舱提交

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aurry_agent::{
    AgentArtifactPayload, AgentEvent, AgentSessionState, JsWorkbenchConfig,
    ToolApprovalDecision, infer_chart_spec_from_table, run_js_workbench_script_cancellable,
};
use aurry_core::KernelHandle;
use aurry_proto::{
    InlineTweakSpan, SpatialStage, ThemePreference, WorkbenchAction, WorkspaceKind,
};
use aurry_storage::cn_format::{format_audit_timestamp, format_cn_rows};
use aurry_storage::quote_ident;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::agent_view::{
    AgentArtifact, AgentExecutionStep, AgentRightTab, AgentSessionRecord, AgentStepTrace,
    AgentTurnRecord, PendingToolApproval, PendingUserDecision, TraceStatus,
};
use crate::workspace::{AurryWorkspace, HeavyOpKind};
use crate::workspace_state::RunningAgentSession;

impl AurryWorkspace {
    pub(crate) fn workspace_key_and_label(kind: &WorkspaceKind) -> (String, String) {
        match kind {
            WorkspaceKind::InMemory => ("__memory__".to_string(), "临时工作台".to_string()),
            WorkspaceKind::UserFile(p) => (p.to_string_lossy().into_owned(), kind.display_title()),
        }
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn load_persisted_agent_sessions_for_boot(
        kernel: &KernelHandle,
        ws_kind: &WorkspaceKind,
    ) -> (
        String,
        String,
        String,
        Vec<AgentTurnRecord>,
        Arc<Mutex<AgentSessionState>>,
        Vec<AgentSessionRecord>,
        usize,
    ) {
        let (def_key, def_label) = Self::workspace_key_and_label(ws_kind);
        let saved = kernel
            .list_agent_conversations_blocking(48)
            .unwrap_or_default();

        let mut parsed_list: Vec<AgentSessionRecord> = Vec::new();
        let mut next_id = 1usize;
        for rec in saved {
            let Ok(mut turns) = serde_json::from_str::<Vec<AgentTurnRecord>>(&rec.turns_json) else {
                continue;
            };
            if turns.is_empty() {
                continue;
            }
            // 防呆自愈：重启后任何未确认的历史 `ask_user` 决策卡均已无活跃 oneshot 接收端，自动标为已过期，绝不误吞新对话输入！
            for t in &mut turns {
                t.is_streaming = false;
                if let Some(ref mut dec) = t.pending_decision
                    && dec.answered_choice.is_none()
                {
                    dec.answered_choice = Some("（会话重启前未确认）".to_string());
                }
                if let Some(ref mut appr) = t.pending_approval
                    && appr.decision_receipt.is_none()
                {
                    appr.decision_receipt = Some("（会话重启前未审批）".to_string());
                }
            }
            let state: AgentSessionState =
                serde_json::from_str(&rec.brain_json).unwrap_or_default();
            parsed_list.push(AgentSessionRecord {
                id: next_id,
                session_uid: rec.session_id,
                workspace_key: rec.workspace_key,
                workspace_label: rec.workspace_label,
                title: rec.title,
                updated_label: rec.updated_label,
                turns,
                session_state: Arc::new(Mutex::new(state)),
                saved_scroll_y: None,
                auto_follow: true,
            });
            next_id += 1;
        }

        if let Some(latest) = parsed_list.first().cloned() {
            // `list_agent_conversations` 按 updated_ts DESC 返回，UI 历史区 `.rev()` 展示，所以其余项反转后最旧在前、最新在后
            let mut archived: Vec<AgentSessionRecord> = parsed_list.into_iter().skip(1).collect();
            archived.reverse();
            return (
                latest.session_uid,
                latest.workspace_key,
                latest.workspace_label,
                latest.turns,
                latest.session_state,
                archived,
                next_id,
            );
        }

        (
            format!("sess_{}", uuid::Uuid::new_v4().simple()),
            def_key,
            def_label,
            Vec::new(),
            Arc::new(Mutex::new(AgentSessionState::new())),
            Vec::new(),
            1,
        )
    }

    /// 将当前活跃沉浸式星轨对话非阻塞持久化写入 `meta.sqlite`（跨关闭/重启完整保留）
    pub(crate) fn persist_active_agent_session(&self) {
        if self.agent.agent_turns.is_empty() {
            return;
        }
        let title = self
            .agent.agent_turns
            .first()
            .map(|t| {
                let s: String = t.prompt.chars().take(28).collect();
                if t.prompt.chars().count() > 28 {
                    format!("{}…", s)
                } else {
                    s
                }
            })
            .unwrap_or_else(|| "星轨业务对话".to_string());
        let updated_label = self
            .agent.agent_turns
            .last()
            .map(|t| t.timestamp_label.clone())
            .unwrap_or_default();
        let (cur_key, cur_label) = Self::workspace_key_and_label(&self.snapshot.workspace_kind);
        let (ws_key, ws_label) = if cur_key != "__memory__" {
            (cur_key, cur_label)
        } else {
            (
                self.agent.active_agent_session_ws_key.clone(),
                self.agent.active_agent_session_ws_label.clone(),
            )
        };
        let Ok(turns_json) = serde_json::to_string(&self.agent.agent_turns) else {
            return;
        };
        let brain_json = {
            let guard = self.agent.agent_session_state.lock();
            serde_json::to_string(&*guard).unwrap_or_else(|_| "{}".to_string())
        };
        let rec = aurry_proto::PersistedAgentSessionRecord {
            session_id: self.agent.active_agent_session_uid.clone(),
            workspace_key: ws_key,
            workspace_label: ws_label,
            title,
            updated_ts: chrono::Utc::now().timestamp(),
            updated_label,
            turn_count: self.agent.agent_turns.len(),
            turns_json,
            brain_json,
        };
        self.kernel.save_agent_conversation_async(rec);
    }

    /// 沉浸式对话流滚轮智能跟随控制：
    /// 用户向上翻阅历史立即暂停吸底并浮现「回到底部」胶囊；滚回底部区域自动恢复吸底跟随
    pub(crate) fn on_agent_stream_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_y = f32::from(ev.delta.pixel_delta(px(20.0)).y);
        let off_y = f32::from(self.agent.agent_scroll_handle.offset().y);
        let max_y = f32::from(self.agent.agent_scroll_handle.max_offset().y);
        // 预测本次滚轮后的距底距离（offset.y <= 0, max_y >= 0, dist_from_bottom = max_y + off_y）
        let predicted_off_y = (off_y + delta_y).clamp(-max_y, 0.0);
        let dist_from_bottom = (max_y + predicted_off_y).max(0.0);

        let prev_follow = self.agent.agent_auto_follow;
        let prev_pill = self.agent.agent_scroll_show_bottom_pill;
        let prev_sel = self.agent.selected_agent_turn;

        if delta_y > 0.5 && dist_from_bottom > 36.0 {
            self.agent.agent_auto_follow = false;
        } else if dist_from_bottom <= 48.0 {
            self.agent.agent_auto_follow = true;
        }
        self.agent.agent_scroll_show_bottom_pill = !self.agent.agent_auto_follow && dist_from_bottom > 96.0;

        if !self.agent.agent_turns.is_empty() {
            let visible_ix = if dist_from_bottom <= 48.0 {
                self.agent.agent_turns.len() - 1
            } else {
                self.agent.agent_scroll_handle
                    .top_item()
                    .min(self.agent.agent_turns.len() - 1)
            };
            self.agent.selected_agent_turn = Some(visible_ix);
        }

        if prev_follow != self.agent.agent_auto_follow
            || prev_pill != self.agent.agent_scroll_show_bottom_pill
            || prev_sel != self.agent.selected_agent_turn
        {
            cx.notify();
        }
    }

    /// 指令舱上方悬浮回复框滚轮智能吸底控制
    pub(crate) fn on_hud_reply_wheel(&mut self, ev: &ScrollEvent, _cx: &mut Context<Self>) {
        let delta_y = f32::from(ev.delta.pixel_delta(px(20.0)).y);
        let off_y = f32::from(self.agent.hud_reply_scroll_handle.offset().y);
        let max_y = f32::from(self.agent.hud_reply_scroll_handle.max_offset().y);
        let predicted_off_y = (off_y + delta_y).clamp(-max_y, 0.0);
        let dist_from_bottom = (max_y + predicted_off_y).max(0.0);
        if delta_y > 0.5 && dist_from_bottom > 24.0 {
            self.agent.hud_reply_auto_follow = false;
        } else if dist_from_bottom <= 36.0 {
            self.agent.hud_reply_auto_follow = true;
        }
    }

    /// 左侧微刻点精准跳转至指定对话章节顶部，并同步右侧全息视界舱
    pub(crate) fn jump_agent_to_turn(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.agent.agent_turns.len() {
            return;
        }
        self.agent.selected_agent_turn = Some(idx);
        let is_last = idx + 1 == self.agent.agent_turns.len();
        self.agent.agent_auto_follow = is_last;
        self.agent.agent_scroll_show_bottom_pill = !is_last;
        self.agent.agent_scroll_handle.scroll_to_top_of_item(idx);
        cx.notify();
    }

    /// 一键吸底回看最新对话并重新开启智能跟随
    pub(crate) fn jump_agent_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.agent.agent_auto_follow = true;
        self.agent.agent_scroll_show_bottom_pill = false;
        if let Some(last) = self.agent.agent_turns.len().checked_sub(1) {
            self.agent.selected_agent_turn = Some(last);
        }
        self.agent.agent_scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    /// 将任意步骤或 Markdown 代码块中的 SQL 一键载入 SQL 编辑器并切至数据表视图复现
    pub(crate) fn load_sql_into_editor_and_open(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = sql.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.sheet.sql_pane_open = true;
        self.sheet.sql_editor.update(cx, |ed, cx| {
            ed.set_value(trimmed.clone(), window, cx);
            ed.focus(window, cx);
        });
        self.apply_action(
            WorkbenchAction::SwitchStage(SpatialStage::Sheet),
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast("已载入 SQL 至工作台编辑器（⌘↵ / Ctrl+Enter 即可复现运行）", cx);
    }

    /// 将 AI 生成并已验证的 QuickJS 剧本一键固化为 0 Token 本地可复跑配方（`/配方名`）
    pub(crate) fn save_script_as_recipe(
        &mut self,
        suggested_title: &str,
        script: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = script.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let clean_name: String = suggested_title
            .trim()
            .trim_start_matches("QuickJS 剧本 · ")
            .trim_start_matches("QuickJS 分析剧本 · ")
            .trim_start_matches("QuickJS 离线清洗 → ")
            .trim_start_matches("JS 剧本 · ")
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '/')
            .take(14)
            .collect();
        let trigger = if clean_name.is_empty() {
            "/本地脚本配方".to_string()
        } else {
            format!("/{}", clean_name)
        };
        let desc = if suggested_title.trim().is_empty() {
            "0 Token 本地可复跑 JS 配方".to_string()
        } else {
            format!("0 Token 配方 · {}", suggested_title.trim())
        };
        self.apply_action(
            WorkbenchAction::SavePythonRecipe {
                trigger: trigger.clone(),
                description: desc,
                script: trimmed,
            },
            "用户",
            window,
            cx,
        );
        self.show_ephemeral_toast(
            format!("已固化为 0 Token 配方 {}，底部指令栏输入即可零成本复跑", trigger),
            cx,
        );
    }

    /// 0 Token 本地确定性复跑已固化的 QuickJS 配方（零网络出境、毫秒执行、支持随时点击「制止」秒断）
    pub(crate) fn execute_script_recipe_directly(
        &mut self,
        trigger: String,
        description: String,
        script: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_active_agent_stream(cx);
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());

        let turn_id = self.agent.agent_turns.len() + 1;
        let turn_idx = self.agent.agent_turns.len();
        self.agent.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: format!("{}（0 Token 本地配方）", trigger),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: format!("正在本地 QuickJS 沙箱中 0 Token 复跑配方 **{}**…", trigger),
            is_streaming: true,
            error: None,
            traces: vec![AgentStepTrace::running(
                format!("配方 · {}", trigger),
                description.clone(),
            )],
            execution_steps: vec![AgentExecutionStep {
                step_no: 1,
                tool_name: "run_js_workbench".into(),
                label: format!("0 Token 配方 · {}", trigger),
                risk: aurry_proto::ToolRiskLevel::L1Reversible,
                ok: true,
                is_running: true,
                detail: "本地 QuickJS 沙箱执行中…".into(),
                elapsed_ms: None,
                input_code: Some(script.clone()),
                artifact: None,
                charts: Vec::new(),
            }],
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            pending_approval: None,
            airlock_badge: None,
            current_phase: aurry_agent::HarnessPhase::ToolExecuting,
        });
        self.agent.selected_agent_turn = Some(turn_idx);
        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.agent.agent_floating_bubble_open = true;
        }
        cx.notify();

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.agent.local_recipe_cancel = Some((turn_id, cancel_flag.clone()));
        let op_id = self.begin_heavy_op(format!("正在运行配方 {}…", trigger), HeavyOpKind::Script, cx);

        let kernel = self.kernel.clone();
        let script_bg = script.clone();
        let cfg = JsWorkbenchConfig {
            posture: aurry_proto::SecurityPosture::TrustedIntranet,
            approval_mode: self.snapshot.settings.llm_config.tool_approval_mode,
            local_trusted_context: true,
            timeout_secs: 0,
            max_bridge_calls: 0,
            ..Default::default()
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let k_for_js = kernel.clone();
        let cancel_for_thread = cancel_flag.clone();
        let _ = std::thread::Builder::new()
            .name("aurry-js-recipe-runner".into())
            .spawn(move || {
                let res = run_js_workbench_script_cancellable(
                    &script_bg,
                    k_for_js,
                    cfg,
                    Some(cancel_for_thread),
                );
                let _ = tx.send(res);
            });

        self.tasks.script_recipe_slot.replace(cx.spawn_in(window, async move |this, cx| {
            match rx.await {
                Ok(res) => {
                    let was_cancelled = cancel_flag.load(Ordering::Relaxed);
                    let next_snap = if !was_cancelled && res.as_ref().is_ok_and(|o| o.snapshot_mutated) {
                        kernel.snapshot().await.ok()
                    } else {
                        None
                    };
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.agent.local_recipe_cancel.as_ref().is_some_and(|(id, _)| *id == turn_id) {
                            this.agent.local_recipe_cancel = None;
                        }
                        this.end_heavy_op(op_id, cx);
                        if was_cancelled {
                            cx.notify();
                            return;
                        }
                        match res {
                        Ok(out) => {
                            let action_summaries: Vec<String> = out
                                .actions
                                .iter()
                                .map(|a| format!("[{}] {}", a.op, a.summary))
                                .collect();
                            let mut reply_lines = vec![format!(
                                "已完成 0 Token 本地配方 **{}**（耗时 **{}ms**，共 {} 项桥接动作）。",
                                trigger,
                                out.elapsed_ms,
                                out.actions.len()
                            )];
                            if !out.created_tables.is_empty() {
                                let tbls = out
                                    .created_tables
                                    .iter()
                                    .map(|(n, r)| format!("`{}`（{}）", n, format_cn_rows(*r)))
                                    .collect::<Vec<_>>()
                                    .join("、");
                                reply_lines.push(format!("- **物化新表**：{}", tbls));
                            }
                            if !out.exported_files.is_empty() {
                                reply_lines.push(format!(
                                    "- **导出交付**：{}",
                                    out.exported_files.join("、")
                                ));
                            }
                            if !out.charts.is_empty() {
                                reply_lines.push(format!(
                                    "- **生成图表**：{} 张（已在右侧过程面板渲染）",
                                    out.charts.len()
                                ));
                            }
                            if let Some(ref sm) = out.summary_markdown {
                                reply_lines.push(String::new());
                                reply_lines.push(sm.clone());
                            }
                            if !out.stdout_log.trim().is_empty() {
                                reply_lines.push(format!(
                                    "\n```text\n{}\n```",
                                    out.stdout_log.trim()
                                ));
                            }

                            let art = AgentArtifact::JsWorkbenchResult {
                                title: trigger.clone(),
                                script: script.clone(),
                                action_summaries,
                                created_tables: out.created_tables,
                                exported_files: out.exported_files,
                                headers: out.preview_headers,
                                sample_rows: out.preview_rows,
                                total_rows: out.preview_total_rows,
                                stdout_log: out.stdout_log,
                                tainted_secret_columns: out.tainted_secret_columns,
                                elapsed_ms: out.elapsed_ms,
                            };
                            let last_chart = out.charts.last().cloned();
                            if let Some(t) = this.agent.agent_turns.get_mut(turn_idx) {
                                t.is_streaming = false;
                                t.current_phase = aurry_agent::HarnessPhase::Completed;
                                t.response = reply_lines.join("\n");
                                t.traces = vec![AgentStepTrace::done_tool(
                                    format!("0 Token 配方 · {}", trigger),
                                    format!("{} 项动作 · {}ms", out.actions.len(), out.elapsed_ms),
                                    aurry_proto::ToolRiskLevel::L1Reversible,
                                    out.elapsed_ms,
                                )];
                                if let Some(st) = t.execution_steps.first_mut() {
                                    st.is_running = false;
                                    st.ok = true;
                                    st.elapsed_ms = Some(out.elapsed_ms);
                                    st.detail = format!(
                                        "0 Token 复跑成功 · {} 项动作",
                                        out.actions.len()
                                    );
                                    st.artifact = Some(art.clone());
                                    st.charts = out.charts;
                                }
                                t.artifact = Some(art);
                                t.chart = last_chart;
                                t.pending_l2 = out.pending_l2_approval;
                            }
                            this.agent.agent_right_tab = AgentRightTab::Artifacts;
                            if let Some(snap) = next_snap {
                                *this.sheet.completion_items_shared.lock() = snap.completions.clone();
                                this.reset_sheet_viewport(snap.sheet_page.as_ref(), cx);
                                this.snapshot = snap;
                            }
                            this.show_ephemeral_toast(
                                format!("0 Token 配方 {} 复跑完成（{}ms）", trigger, out.elapsed_ms),
                                cx,
                            );
                        }
                        Err(e) => {
                            let msg = format!("{}", e);
                            if let Some(t) = this.agent.agent_turns.get_mut(turn_idx) {
                                t.is_streaming = false;
                                t.current_phase = aurry_agent::HarnessPhase::Failed;
                                t.error = Some(msg.clone());
                                t.response = format!("配方 **{}** 本地复跑出错：{}", trigger, msg);
                                t.traces = vec![AgentStepTrace::error(
                                    format!("0 Token 配方 · {}", trigger),
                                    msg.clone(),
                                )];
                                if let Some(st) = t.execution_steps.first_mut() {
                                    st.is_running = false;
                                    st.ok = false;
                                    st.detail = msg;
                                }
                            }
                        }
                        }
                        this.persist_active_agent_session();
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.agent.local_recipe_cancel.as_ref().is_some_and(|(id, _)| *id == turn_id) {
                            this.agent.local_recipe_cancel = None;
                        }
                        this.end_heavy_op(op_id, cx);
                        if !cancel_flag.load(Ordering::Relaxed)
                            && let Some(t) = this.agent.agent_turns.get_mut(turn_idx)
                        {
                            t.is_streaming = false;
                            t.error = Some("QuickJS 沙箱通道意外中断".into());
                        }
                        cx.notify();
                    });
                }
            }
        }));
    }

    /// 无损切换至悬浮会话清单中的指定历史星轨（后台运行中的会话继续并发推演，绝不中断；双向精准记忆滚动锚点）
    pub(crate) fn switch_to_agent_session(&mut self, target_id: usize, cx: &mut Context<Self>) {
        self.capture_agent_scroll_anchor();
        let prev_was_running = self.is_active_session_running();
        let Some(pos) = self.agent.agent_sessions.iter().position(|s| s.id == target_id) else {
            return;
        };
        let target = self.agent.agent_sessions.remove(pos);
        // 把当前正在进行的非空会话归档回历史列表并落盘，实现双向无缝来回切
        if !self.agent.agent_turns.is_empty() {
            self.persist_active_agent_session();
            let title = self
                .agent.agent_turns
                .first()
                .map(|t| {
                    let s: String = t.prompt.chars().take(28).collect();
                    if t.prompt.chars().count() > 28 {
                        format!("{}…", s)
                    } else {
                        s
                    }
                })
                .unwrap_or_else(|| "历史星轨对话".to_string());
            let updated_label = self
                .agent.agent_turns
                .last()
                .map(|t| t.timestamp_label.clone())
                .unwrap_or_default();
            let sid = self.agent.next_agent_session_id;
            self.agent.next_agent_session_id = self.agent.next_agent_session_id.wrapping_add(1);
            let prev_turns = std::mem::take(&mut self.agent.agent_turns);
            let prev_state = std::mem::replace(
                &mut self.agent.agent_session_state,
                target.session_state.clone(),
            );
            let prev_uid =
                std::mem::replace(&mut self.agent.active_agent_session_uid, target.session_uid);
            let prev_ws_key =
                std::mem::replace(&mut self.agent.active_agent_session_ws_key, target.workspace_key);
            let prev_ws_label = std::mem::replace(
                &mut self.agent.active_agent_session_ws_label,
                target.workspace_label,
            );
            self.agent.agent_sessions.push(AgentSessionRecord {
                id: sid,
                session_uid: prev_uid,
                workspace_key: prev_ws_key,
                workspace_label: prev_ws_label,
                title,
                updated_label,
                turns: prev_turns,
                session_state: prev_state,
                saved_scroll_y: self.agent.saved_scroll_y,
                auto_follow: self.agent.agent_auto_follow,
            });
        } else {
            self.agent.active_agent_session_uid = target.session_uid;
            self.agent.active_agent_session_ws_key = target.workspace_key;
            self.agent.active_agent_session_ws_label = target.workspace_label;
            self.agent.agent_session_state = target.session_state;
        }
        self.agent.agent_turns = target.turns;
        self.agent.selected_agent_turn = self.agent.agent_turns.len().checked_sub(1);
        self.agent.agent_thinking_expanded.clear();
        self.agent.selected_artifact_step.clear();
        self.agent.agent_session_menu_open = false;
        self.agent.agent_auto_follow = target.auto_follow;
        self.agent.saved_scroll_y = target.saved_scroll_y;
        self.agent.unread_while_scrolled = false;
        self.agent.agent_scroll_show_bottom_pill = !target.auto_follow;
        self.schedule_agent_scroll_restore(cx);
        self.persist_active_agent_session();
        if prev_was_running {
            self.show_ephemeral_toast("已切换会话（原对话继续在后台推演）", cx);
        }
        cx.notify();
    }

    /// 响应 `ask_user` 挂起决策卡片：记录已选方案并通过 oneshot 频道瞬间唤醒后台 Agent
    pub(crate) fn answer_pending_user_decision(
        &mut self,
        turn_idx: usize,
        choice: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn) = self.agent.agent_turns.get_mut(turn_idx)
            && let Some(ref mut dec) = turn.pending_decision
            && dec.answered_choice.is_none()
        {
            dec.answered_choice = Some(choice.clone());
            if let Some(tx) = dec.reply_tx.lock().take() {
                let _ = tx.send(choice);
            }
            self.persist_active_agent_session();
            cx.notify();
        }
    }

    /// 跳过/取消当前挂起的 `ask_user` 问询卡，温和通知模型继续或给出建议
    pub(crate) fn cancel_pending_user_decision(
        &mut self,
        turn_idx: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn) = self.agent.agent_turns.get_mut(turn_idx)
            && let Some(ref mut dec) = turn.pending_decision
            && dec.answered_choice.is_none()
        {
            dec.answered_choice = Some("已跳过此问询".to_string());
            if let Some(tx) = dec.reply_tx.lock().take() {
                let _ = tx.send("__CANCEL_DECISION__".to_string());
            }
            self.persist_active_agent_session();
            cx.notify();
        }
    }

    /// 响应高危操作/写改审批卡片：记录不可变回执微标并通过 oneshot 频道实时唤醒挂起的 Agent 执行或放弃
    pub(crate) fn answer_pending_tool_approval(
        &mut self,
        turn_idx: usize,
        decision: ToolApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn) = self.agent.agent_turns.get_mut(turn_idx)
            && let Some(ref mut appr) = turn.pending_approval
            && appr.decision_receipt.is_none()
        {
            let receipt = decision.receipt_label();
            appr.decision_receipt = Some(receipt.clone());
            turn.pending_l2 = None;
            if let Some(tx) = appr.reply_tx.lock().take() {
                let _ = tx.send(decision);
            }
            self.show_ephemeral_toast(format!("审批已生效：{}", receipt), cx);
            self.persist_active_agent_session();
            cx.notify();
        }
    }

    /// 随时 0ms 物理制止「当前会话」正在执行的 AI 推理、HTTP 流、QuickJS 剧本、DuckDB 查询或挂起问询/审批
    pub(crate) fn stop_active_agent_stream(&mut self, cx: &mut Context<Self>) {
        let active_uid = self.agent.active_agent_session_uid.clone();
        let mut stopped_any = false;
        if let Some(running) = self.agent.running_sessions.remove(&active_uid) {
            // 同步触发 AtomicBool + tokio CancellationToken：0ms 断开 SSE / reqwest / QuickJS / ask_user / approval
            running.cancel.cancel();
            stopped_any = true;
            if self.agent.running_sessions.is_empty() {
                self.tasks.agent_stream_ticker_slot.cancel();
                self.kernel.interrupt_agent();
                if self.kernel.is_agent_write_active() {
                    self.kernel.interrupt_write();
                }
            }
        }
        if let Some((_, recipe_flag)) = self.agent.local_recipe_cancel.take() {
            recipe_flag.store(true, Ordering::Relaxed);
            self.tasks.script_recipe_slot.cancel();
            self.kernel.interrupt_agent();
            self.kernel.interrupt_write();
            if self
                .tasks
                .active_heavy_op
                .as_ref()
                .is_some_and(|op| op.kind == HeavyOpKind::Script)
            {
                self.tasks.active_heavy_op = None;
                self.tasks.heavy_op_slot.cancel();
            }
            stopped_any = true;
        }
        if let Some(last) = self.agent.agent_turns.last_mut()
            && (last.is_streaming
                || last
                    .pending_decision
                    .as_ref()
                    .is_some_and(|d| d.answered_choice.is_none())
                || last
                    .pending_approval
                    .as_ref()
                    .is_some_and(|a| a.decision_receipt.is_none()))
        {
            last.is_streaming = false;
            last.current_phase = aurry_agent::HarnessPhase::Cancelled;
            stopped_any = true;
            for tr in &mut last.traces {
                if tr.status == TraceStatus::Running {
                    tr.status = TraceStatus::Info;
                    tr.detail = "已手动制止".into();
                }
            }
            for step in &mut last.execution_steps {
                if step.is_running {
                    step.is_running = false;
                    step.ok = false;
                    step.detail = "已手动制止".into();
                }
            }
            if let Some(ref mut dec) = last.pending_decision
                && dec.answered_choice.is_none()
            {
                dec.answered_choice = Some("已手动制止".into());
                let _ = dec.reply_tx.lock().take();
            }
            if let Some(ref mut appr) = last.pending_approval
                && appr.decision_receipt.is_none()
            {
                appr.decision_receipt = Some("已手动制止".into());
                if let Some(tx) = appr.reply_tx.lock().take() {
                    let _ = tx.send(ToolApprovalDecision::Reject(Some("用户已手动制止".into())));
                }
            }
            if last.response.trim().is_empty() {
                last.response = "已按要求制止本轮生成。".into();
            }
        }
        if stopped_any {
            self.persist_active_agent_session();
            self.show_ephemeral_toast("已制止 AI 执行", cx);
        }
        cx.notify();
    }

    /// 启动一轮真实流式 AI-Native Agent Harness 闭环（含完整多轮大脑记忆、会话级空气锁、同权工具与界面实时联动）
    pub(crate) fn launch_streaming_agent_turn(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_active_agent_stream(cx);

        let focus = self.build_focus_context();

        let turn_id = self.agent.agent_turns.len() + 1;
        let turn_idx = self.agent.agent_turns.len();
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());
        self.agent.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: prompt.clone(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: String::new(),
            is_streaming: true,
            error: None,
            traces: Vec::new(),
            execution_steps: Vec::new(),
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            pending_approval: None,
            airlock_badge: None,
            current_phase: aurry_agent::HarnessPhase::ToolExecuting,
        });
        self.agent.selected_agent_turn = Some(turn_idx);
        self.agent.agent_auto_follow = true;
        self.agent.agent_scroll_show_bottom_pill = false;
        self.agent.hud_reply_auto_follow = true;
        self.agent.agent_scroll_handle.scroll_to_bottom();
        self.agent.hud_reply_scroll_handle.scroll_to_bottom();
        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.agent.agent_floating_bubble_open = true;
        }

        let session_uid = self.agent.active_agent_session_uid.clone();
        let (mut rx, cancel) = self.agent.agent_runtime.spawn_agent_turn(
            prompt,
            focus,
            self.agent.agent_session_state.clone(),
            self.kernel.clone(),
        );
        let cancel_for_map = cancel.clone();
        let cancel_for_ui = cancel.clone();
        // 轻量 1s 计时器：只要有任意星轨会话在并发运行即活跃，让慢思考模型实时显示秒表
        self.tasks.agent_stream_ticker_slot.replace(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(1))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        let running = !this.agent.running_sessions.is_empty();
                        if running {
                            cx.notify();
                        }
                        running
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        }));
        cx.notify();

        let kernel_for_snap = self.kernel.clone();
        let uid_loop = session_uid.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            // 统一并发宪章：使用 tokio::sync::mpsc 事件驱动 `.await`（0 空转轮询），并在收到首条事件后合批排空
            while let Some(first_ev) = rx.recv().await {
                if cancel_for_ui.is_cancelled() {
                    break;
                }
                let mut batch = vec![first_ev];
                while let Ok(ev) = rx.try_recv() {
                    batch.push(ev);
                }

                if !batch.is_empty() {
                    let mut finished_turn = false;
                    let mut refresh_snap_async = false;
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if cancel_for_ui.is_cancelled() {
                            finished_turn = true;
                            return;
                        }
                        let is_foreground = this.agent.active_agent_session_uid == uid_loop;
                        let mut needs_snap_refresh = false;
                        let mut stream_grew = false;
                        let mut force_reveal_bottom = false;
                        for ev in batch {
                            match ev {
                                AgentEvent::PhaseChanged { phase, .. } => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.current_phase = phase;
                                    }
                                }
                                AgentEvent::ThinkingDelta(delta) => {
                                    stream_grew = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.thinking.push_str(&delta);
                                    }
                                }
                                AgentEvent::ContentDelta(delta) => {
                                    stream_grew = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.response.push_str(&delta);
                                    }
                                }
                                AgentEvent::ToolStarted {
                                    name,
                                    risk,
                                    label,
                                    input_code,
                                } => {
                                    stream_grew = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.traces.push(AgentStepTrace::running(
                                            label.clone(),
                                            "执行中…",
                                        ));
                                        let step_no = t.execution_steps.len() + 1;
                                        t.execution_steps.push(AgentExecutionStep {
                                            step_no,
                                            tool_name: name,
                                            label,
                                            risk,
                                            ok: true,
                                            is_running: true,
                                            detail: "执行中…".into(),
                                            elapsed_ms: None,
                                            input_code,
                                            artifact: None,
                                            charts: Vec::new(),
                                        });
                                    }
                                }
                                AgentEvent::ToolFinished {
                                    name,
                                    risk,
                                    ok,
                                    label,
                                    detail,
                                    elapsed_ms,
                                    snapshot_mutated,
                                    input_code,
                                } => {
                                    stream_grew = true;
                                    if snapshot_mutated {
                                        needs_snap_refresh = true;
                                    }
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        let next_tr = if ok {
                                            AgentStepTrace::done_tool(
                                                label.clone(),
                                                detail.clone(),
                                                risk,
                                                elapsed_ms,
                                            )
                                        } else {
                                            AgentStepTrace::error(label.clone(), detail.clone())
                                        };
                                        if let Some(last_running) = t
                                            .traces
                                            .iter_mut()
                                            .rev()
                                            .find(|tr| {
                                                tr.status == crate::agent_view::TraceStatus::Running
                                            })
                                        {
                                            *last_running = next_tr;
                                        } else {
                                            t.traces.push(next_tr);
                                        }

                                        if let Some(step) = t
                                            .execution_steps
                                            .iter_mut()
                                            .rev()
                                            .find(|s| s.is_running)
                                        {
                                            step.tool_name = name;
                                            step.label = label;
                                            step.risk = risk;
                                            step.ok = ok;
                                            step.is_running = false;
                                            step.detail = detail;
                                            step.elapsed_ms = Some(elapsed_ms);
                                            if step.input_code.is_none() {
                                                step.input_code = input_code;
                                            }
                                        } else {
                                            let step_no = t.execution_steps.len() + 1;
                                            t.execution_steps.push(AgentExecutionStep {
                                                step_no,
                                                tool_name: name,
                                                label,
                                                risk,
                                                ok,
                                                is_running: false,
                                                detail,
                                                elapsed_ms: Some(elapsed_ms),
                                                input_code,
                                                artifact: None,
                                                charts: Vec::new(),
                                            });
                                        }
                                    }
                                }
                                AgentEvent::NeedUserDecision { request, reply_tx } => {
                                    stream_grew = true;
                                    force_reveal_bottom = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.pending_decision = Some(PendingUserDecision {
                                            request,
                                            reply_tx,
                                            answered_choice: None,
                                        });
                                    }
                                }
                                AgentEvent::NeedToolApproval { request, reply_tx } => {
                                    stream_grew = true;
                                    force_reveal_bottom = true;
                                    needs_snap_refresh = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.pending_approval = Some(PendingToolApproval {
                                            request,
                                            reply_tx,
                                            decision_receipt: None,
                                        });
                                    }
                                }
                                AgentEvent::ArtifactReady(art) => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        let mapped = match art {
                                            AgentArtifactPayload::SqlResult {
                                                sql,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                elapsed_ms,
                                            } => AgentArtifact::SqlResult {
                                                sql,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                elapsed_ms,
                                            },
                                            AgentArtifactPayload::JsCleanResult {
                                                table_name,
                                                script,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                elapsed_ms,
                                            } => AgentArtifact::JsCleanResult {
                                                table_name,
                                                script,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                elapsed_ms,
                                            },
                                            AgentArtifactPayload::JsWorkbenchResult {
                                                title,
                                                script,
                                                action_summaries,
                                                created_tables,
                                                exported_files,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                tainted_secret_columns,
                                                elapsed_ms,
                                            } => AgentArtifact::JsWorkbenchResult {
                                                title,
                                                script,
                                                action_summaries,
                                                created_tables,
                                                exported_files,
                                                headers,
                                                sample_rows,
                                                total_rows,
                                                stdout_log,
                                                tainted_secret_columns,
                                                elapsed_ms,
                                            },
                                        };
                                        // 完整归档到对应执行步骤，绝不覆盖前序步骤的中间产物！
                                        if let Some(step) = t
                                            .execution_steps
                                            .iter_mut()
                                            .rev()
                                            .find(|s| s.artifact.is_none())
                                        {
                                            step.artifact = Some(mapped.clone());
                                        } else {
                                            let step_no = t.execution_steps.len() + 1;
                                            let (tool_name, label, input_code, elapsed) =
                                                match &mapped {
                                                    AgentArtifact::SqlResult {
                                                        sql,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "execute_sql".to_string(),
                                                        "DuckDB SQL 产物".to_string(),
                                                        Some(sql.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                    AgentArtifact::JsCleanResult {
                                                        table_name,
                                                        script,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "run_js_cleaning".to_string(),
                                                        format!("QuickJS 清洗 → {}", table_name),
                                                        Some(script.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                    AgentArtifact::JsWorkbenchResult {
                                                        title,
                                                        script,
                                                        elapsed_ms,
                                                        ..
                                                    } => (
                                                        "run_js_workbench".to_string(),
                                                        format!("QuickJS 剧本 · {}", title),
                                                        Some(script.clone()),
                                                        Some(*elapsed_ms),
                                                    ),
                                                };
                                            t.execution_steps.push(AgentExecutionStep {
                                                step_no,
                                                tool_name,
                                                label,
                                                risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                                                ok: true,
                                                is_running: false,
                                                detail: "已生成产物".into(),
                                                elapsed_ms: elapsed,
                                                input_code,
                                                artifact: Some(mapped.clone()),
                                                charts: Vec::new(),
                                            });
                                        }
                                        t.artifact = Some(mapped);
                                        if is_foreground { this.agent.agent_right_tab = AgentRightTab::Artifacts; }
                                    }
                                }
                                AgentEvent::ContextLensReady(lens) => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.context_lens = Some(lens);
                                    }
                                }
                                AgentEvent::ChartReady(spec) => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        // 挂载到最新执行步骤，支持单步 QuickJS 剧本连续产出多张交互图表！
                                        if let Some(step) = t.execution_steps.last_mut() {
                                            step.charts.push(spec.clone());
                                        }
                                        t.chart = Some(spec);
                                        if is_foreground { this.agent.agent_right_tab = AgentRightTab::Artifacts; }
                                    }
                                }
                                AgentEvent::AirlockDiffReady(diff) => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.airlock_diff = Some(diff.clone());
                                    }
                                    if this.control.session_airlock_diffs.len() >= 40 {
                                        this.control.session_airlock_diffs.remove(0);
                                    }
                                    this.control.session_airlock_diffs
                                        .push((format!("turn-{}", turn_id), diff));
                                }
                                AgentEvent::PendingL2Approval {
                                    table_name,
                                    summary,
                                    affected_rows,
                                } => {
                                    needs_snap_refresh = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.pending_l2 = Some((table_name, summary, affected_rows));
                                    }
                                }
                                AgentEvent::AirlockSummary {
                                    fpe_count,
                                    entity_count,
                                    posture,
                                } => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.airlock_badge = Some((fpe_count, entity_count, posture));
                                    }
                                }
                                AgentEvent::InlineTweaks(tweaks) => {
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.tweaks.extend(tweaks);
                                    }
                                }
                                AgentEvent::Finished { final_response } => {
                                    finished_turn = true;
                                    stream_grew = true;
                                    needs_snap_refresh = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.is_streaming = false;
                                        if t.response.trim().is_empty()
                                            && !final_response.trim().is_empty()
                                        {
                                            t.response = final_response;
                                        }
                                    }
                                }
                                AgentEvent::Error(err_msg) => {
                                    finished_turn = true;
                                    stream_grew = true;
                                    needs_snap_refresh = true;
                                    if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                                        t.is_streaming = false;
                                        t.error = Some(err_msg);
                                    }
                                }
                            }
                        }

                        if stream_grew && is_foreground {
                            if this.agent.agent_auto_follow || force_reveal_bottom {
                                this.agent.agent_auto_follow = true;
                                this.agent.unread_while_scrolled = false;
                                this.agent.agent_scroll_show_bottom_pill = false;
                                let max_y = f32::from(this.agent.agent_scroll_handle.max_offset().y);
                                if max_y > 1.0 {
                                    this.agent.agent_scroll_handle.scroll_to_bottom();
                                }
                            } else {
                                this.agent.unread_while_scrolled = true;
                                this.agent.agent_scroll_show_bottom_pill = true;
                            }
                            if this.agent.hud_reply_auto_follow {
                                this.agent.hud_reply_scroll_handle.scroll_to_bottom();
                            }
                        }

                        if needs_snap_refresh {
                            refresh_snap_async = true;
                        }
                        cx.notify();
                    });

                    // 统一并发宪章：快照刷新放入独立结构化槽位 `agent_snap_refresh_slot`，
                    // 绝不在 `rx.recv().await` 流式吐字主循环内串行 `.await`，确保工具刚执行完下一批正文零阻塞吐字！
                    if refresh_snap_async {
                        let k_snap = kernel_for_snap.clone();
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.tasks.agent_snap_refresh_slot.replace(cx.spawn_in(
                                window,
                                async move |this, cx| {
                                    if let Ok(mut snap) = k_snap.snapshot().await {
                                        let _ = this.update_in(cx, |this, window, cx| {
                                            let prev_sheet_sql = this
                                                .snapshot
                                                .sheet_page
                                                .as_ref()
                                                .map(|p| (p.sql.clone(), p.total_rows));
                                            let next_sheet_sql = snap
                                                .sheet_page
                                                .as_ref()
                                                .map(|p| (p.sql.clone(), p.total_rows));
                                            let sheet_actually_changed =
                                                prev_sheet_sql != next_sheet_sql;
                                            let cur_stage = this.snapshot.stage.clone();
                                            let entering_import = snap.stage
                                                == SpatialStage::ImportStaging
                                                && snap.import_session.is_some();
                                            // 绝不因后台写预演或查询把用户从沉浸对话强行拉回表格页；仅在显式导入预演时切换舞台
                                            if !entering_import {
                                                snap.stage = cur_stage;
                                            }
                                            if matches!(
                                                snap.stage,
                                                SpatialStage::Folio
                                                    | SpatialStage::Sheet
                                                    | SpatialStage::ImportStaging
                                            ) {
                                                this.base_stage = snap.stage.clone();
                                            }
                                            Self::sync_gpui_theme(&snap.settings, cx);
                                            *this.sheet.completion_items_shared.lock() =
                                                snap.completions.clone();
                                            if sheet_actually_changed {
                                                this.reset_sheet_viewport(
                                                    snap.sheet_page.as_ref(),
                                                    cx,
                                                );
                                                if let Some(ref page) = snap.sheet_page {
                                                    let sql_copy = page.sql.clone();
                                                    this.sheet.sql_editor.update(cx, |ed, cx| {
                                                        ed.set_value(sql_copy, window, cx);
                                                    });
                                                }
                                            }
                                            this.snapshot = snap;
                                            if entering_import {
                                                this.sync_import_inputs_from_snapshot(window, cx);
                                            }
                                            cx.notify();
                                        });
                                    }
                                },
                            ));
                        });
                    }

                    if finished_turn {
                        break;
                    }
                }

                // 75ms 平滑批处理节流（~13.3 FPS 稳态流式排版，杜绝高频 Markdown 重排抖动）
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
            }

            let _ = this.update_in(cx, |this, _, cx| {
                let should_remove = this
                    .agent
                    .running_sessions
                    .get(&uid_loop)
                    .is_some_and(|r| r.turn_id == turn_id);
                if should_remove {
                    this.agent.running_sessions.remove(&uid_loop);
                }
                if this.agent.running_sessions.is_empty() {
                    this.tasks.agent_stream_ticker_slot.cancel();
                }
                if let Some(t) = this.session_turn_mut(&uid_loop, turn_id) {
                    t.is_streaming = false;
                }
                this.persist_session_by_uid(&uid_loop);
                cx.notify();
            });
        });

        self.agent.running_sessions.insert(
            session_uid,
            RunningAgentSession {
                turn_id,
                cancel: cancel_for_map,
                started_at: Instant::now(),
                _task: task,
            },
        );
    }

    /// 在智能输入框直接输入 SQL / 统计摘要时的单任务异步快路（零双次 apply_action 互杀、正确核销顶栏计时器、等待真实结果后再写入对话卡）
    fn execute_omni_sql_async(
        &mut self,
        sql: String,
        summary_tag: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stay_in_agent = self.snapshot.stage == SpatialStage::AgentSpace;
        let heavy_label = if sql.trim_start().to_ascii_uppercase().starts_with("CREATE ") {
            "正在物化建表…"
        } else {
            "正在执行 SQL…"
        };
        let op_id = self.begin_heavy_op(heavy_label, HeavyOpKind::Write, cx);

        let turn_id = self.agent.agent_turns.len() + 1;
        let turn_idx = self.agent.agent_turns.len();
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());

        self.agent.agent_turns.push(AgentTurnRecord {
            id: turn_id,
            prompt: sql.clone(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: String::new(),
            is_streaming: true,
            error: None,
            traces: vec![AgentStepTrace::running("本地 SQL 执行", "DuckDB 执行中…")],
            execution_steps: Vec::new(),
            artifact: None,
            chart: None,
            context_lens: None,
            airlock_diff: None,
            tweaks: Vec::new(),
            pending_l2: None,
            pending_decision: None,
            pending_approval: None,
            airlock_badge: None,
            current_phase: aurry_agent::HarnessPhase::ToolExecuting,
        });
        self.agent.selected_agent_turn = Some(turn_idx);
        self.agent.agent_auto_follow = true;
        self.agent.agent_scroll_show_bottom_pill = false;
        self.agent.agent_scroll_handle.scroll_to_bottom();
        cx.notify();

        let kernel = self.kernel.clone();
        let sql_run = sql.clone();
        let seq = self.tasks.action_slot.begin().generation;
        self.tasks.action_slot.attach_current(cx.spawn_in(window, async move |this, cx| {
            let res = kernel
                .call(move |k| {
                    k.dispatch(
                        WorkbenchAction::ExecuteSheetSql {
                            sql: sql_run,
                            summary_tag,
                        },
                        "智能助手",
                    )?;
                    let mut snap = k.snapshot()?;
                    if stay_in_agent && snap.pending_mutation.is_none() {
                        let _ = k.dispatch(
                            WorkbenchAction::SwitchStage(SpatialStage::AgentSpace),
                            "智能助手",
                        );
                        snap.stage = SpatialStage::AgentSpace;
                    }
                    Ok::<_, anyhow::Error>(snap)
                })
                .await
                .and_then(|r| r);

            let _ = this.update_in(cx, |this, window, cx| {
                this.end_heavy_op(op_id, cx);
                match res {
                    Ok(snap) => {
                        let mut traces = Vec::new();
                        let mut artifact = None;
                        let mut pending_l2 = None;
                        let reply: String;
                        if let Some(ref mp) = snap.pending_mutation {
                            traces.push(AgentStepTrace::done(
                                "L2 护栏预演",
                                format!("{} 行变更待审阅", mp.affected_rows),
                            ));
                            pending_l2 = Some((
                                mp.target_table.name.clone(),
                                "原地数据变更预演".into(),
                                mp.affected_rows,
                            ));
                            artifact = Some(AgentArtifact::SqlResult {
                                sql: sql.clone(),
                                headers: mp.columns.iter().map(|c| c.name.clone()).collect(),
                                sample_rows: Vec::new(),
                                total_rows: mp.affected_rows,
                                elapsed_ms: mp.elapsed_ms,
                            });
                            reply = format!(
                                "已拦截修改并生成 {} 行差异预演，请核对后决定是否生效。",
                                mp.affected_rows
                            );
                        } else if let Some(ref p) = snap.sheet_page {
                            traces.push(AgentStepTrace::done(
                                "执行完成",
                                format!("{} · {} 毫秒", format_cn_rows(p.total_rows), p.elapsed_ms),
                            ));
                            let sample_rows: Vec<Vec<String>> = p
                                .rows
                                .iter()
                                .take(8)
                                .map(|r| {
                                    r.iter()
                                        .take(6)
                                        .map(|c| c.clone().unwrap_or_else(|| "空".into()))
                                        .collect()
                                })
                                .collect();
                            artifact = Some(AgentArtifact::SqlResult {
                                sql: sql.clone(),
                                headers: p.columns.iter().take(6).map(|c| c.name.clone()).collect(),
                                sample_rows,
                                total_rows: p.total_rows,
                                elapsed_ms: p.elapsed_ms,
                            });
                            reply = format!(
                                "查询完成，共 {}（耗时 {} 毫秒）。",
                                format_cn_rows(p.total_rows),
                                p.elapsed_ms
                            );
                        } else {
                            traces.push(AgentStepTrace::done("执行完成", "语句已生效"));
                            reply = "SQL 语句已执行完成。".into();
                        }

                        let chart = artifact.as_ref().and_then(|a| match a {
                            AgentArtifact::SqlResult {
                                headers,
                                sample_rows,
                                ..
                            } => infer_chart_spec_from_table("查询结果可视化", headers, sample_rows),
                            _ => None,
                        });
                        if let Some(t) = this.agent.agent_turns.get_mut(turn_idx) {
                            t.is_streaming = false;
                            t.response = reply.clone();
                            t.traces = traces;
                            t.pending_l2 = pending_l2;
                            if let Some(ref art) = artifact {
                                let elapsed_ms = match art {
                                    AgentArtifact::SqlResult { elapsed_ms, .. } => Some(*elapsed_ms),
                                    _ => None,
                                };
                                t.execution_steps = vec![AgentExecutionStep {
                                    step_no: 1,
                                    tool_name: "execute_sql".into(),
                                    label: "本地 SQL 极速执行".into(),
                                    risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                                    ok: true,
                                    is_running: false,
                                    detail: reply.clone(),
                                    elapsed_ms,
                                    input_code: Some(sql.clone()),
                                    artifact: Some(art.clone()),
                                    charts: chart.clone().into_iter().collect(),
                                }];
                            }
                            t.artifact = artifact;
                            t.chart = chart;
                        }
                        if this.tasks.action_slot.is_current(seq) {
                            this.finish_apply_action(
                                Ok(snap),
                                true,
                                false,
                                true,
                                false,
                                false,
                                true,
                                window,
                                cx,
                            );
                        }
                        if !stay_in_agent {
                            this.show_ephemeral_toast(reply, cx);
                        }
                        this.persist_active_agent_session();
                        cx.notify();
                    }
                    Err(e) => {
                        let msg = format!("{}", e);
                        if let Some(t) = this.agent.agent_turns.get_mut(turn_idx) {
                            t.is_streaming = false;
                            t.error = Some(msg.clone());
                            t.response = format!("SQL 执行失败：{}", msg);
                            t.traces = vec![AgentStepTrace::error("执行失败", msg.clone())];
                        }
                        this.show_ephemeral_toast(format!("SQL 执行失败：{}", msg), cx);
                        this.persist_active_agent_session();
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(crate) fn handle_omni_submit(
        &mut self,
        raw_input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed_in = raw_input.trim();
        if trimmed_in.is_empty() {
            return;
        }

        // 若当前存在真实活跃的 `ask_user` 问询卡（reply_tx 仍存活），用户在智能对话框直接键入内容并回车即视为自定义答复，原地唤醒 Agent！
        if let Some((pending_idx, _)) = self
            .agent.agent_turns
            .iter()
            .enumerate()
            .rev()
            .find(|(_, t)| {
                t.pending_decision.as_ref().is_some_and(|d| {
                    d.answered_choice.is_none() && d.reply_tx.lock().is_some()
                })
            })
        {
            self.answer_pending_user_decision(pending_idx, trimmed_in.to_string(), cx);
            return;
        }

        // 0. 个人 `/口令` 结晶自动展开：若为 0 Token JS 配方则直接本地毫秒复跑，绝不消耗云端 Token！
        let expanded_owned: String;
        let input: &str = if trimmed_in.starts_with('/') {
            let mut parts = trimmed_in.splitn(2, char::is_whitespace);
            let trig = parts.next().unwrap_or("");
            let extra = parts.next().unwrap_or("").trim();
            if let Some(skill) = self
                .snapshot
                .procedural_skills
                .iter()
                .find(|s| s.trigger.eq_ignore_ascii_case(trig))
                .cloned()
            {
                if skill.kind == aurry_proto::SkillKind::PythonRecipe {
                    self.execute_script_recipe_directly(
                        skill.trigger,
                        skill.description,
                        skill.prompt_template,
                        window,
                        cx,
                    );
                    return;
                }
                expanded_owned = if extra.is_empty() {
                    skill.prompt_template
                } else {
                    format!("{}（补充要求：{}）", skill.prompt_template, extra)
                };
                &expanded_owned
            } else {
                trimmed_in
            }
        } else {
            trimmed_in
        };

        let lower = input.to_ascii_lowercase();
        let mut traces: Vec<AgentStepTrace> = Vec::new();
        let artifact: Option<AgentArtifact> = None;
        let mut tweaks: Vec<InlineTweakSpan> = Vec::new();
        let pending_l2: Option<(String, String, u64)> = None;
        let reply: String;

        // 1. 10ms 零延迟本地快路（确定性高频指令，不浪费云端往返）
        if input == "载入示例" || input == "载入示例数据" || lower == "/demo" {
            self.apply_action(
                WorkbenchAction::SeedSampleAuditWorkspace,
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("载入示例", "3 张表 · 1.28 万行"));
            reply = "已载入中文示例数据集（共 3 张表）。".into();
        } else if input == "粘贴导入" || lower == "/paste" {
            self.import_from_clipboard(window, cx);
            traces.push(AgentStepTrace::done("剪贴板导入", "进入零向导预演"));
            reply = "已解析剪贴板表格数据并进入入库预演。".into();
        } else if input == "导入" || input == "导入文件" || lower == "/import" {
            self.pick_and_import_files(window, cx);
            traces.push(AgentStepTrace::done("打开导入选择器", "Excel / CSV / Parquet / JSON / ZIP"));
            reply = "已唤起文件选择框，选中表格或文件夹即可进入预览。".into();
        } else if self.snapshot.pending_mutation.is_some()
            && (input == "确认" || input == "确认生效" || input == "生效")
        {
            self.apply_action(WorkbenchAction::CommitPendingMutation, "智能助手", window, cx);
            traces.push(AgentStepTrace::done("提交修改", "已写入并留存会话撤回点"));
            reply = "预演变更已提交生效。".into();
        } else if input == "深色" || input == "切换深色" || lower == "/dark" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::ObsidianDark),
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("切换主题", "深空黑曜"));
            reply = "已切换至深空黑曜主题。".into();
        } else if input == "浅色" || input == "切换浅色" || lower == "/light" {
            self.apply_action(
                WorkbenchAction::SetTheme(ThemePreference::PaperLight),
                "智能助手",
                window,
                cx,
            );
            traces.push(AgentStepTrace::done("切换主题", "极地钛白"));
            reply = "已切换至极地钛白主题。".into();
        } else if input == "撤回" || input == "找回" || input == "恢复" {
            if self.snapshot.pending_mutation.is_some() {
                self.apply_action(WorkbenchAction::CancelPendingMutation, "智能助手", window, cx);
                traces.push(AgentStepTrace::done("取消预演", "原表无损"));
                reply = "已取消当前修改预演。".into();
            } else if self.snapshot.can_undo_mutation {
                self.apply_action(WorkbenchAction::UndoLastMutation, "智能助手", window, cx);
                traces.push(AgentStepTrace::done("撤回变更", "已回滚至上一快照"));
                reply = "已无损撤回最近一次数据修改。".into();
            } else if self.snapshot.can_restore_deleted {
                self.apply_action(
                    WorkbenchAction::RestoreLastDeletedTable,
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("恢复数据表", "已还原"));
                reply = "已找回最近移除的数据表。".into();
            } else {
                traces.push(AgentStepTrace::info("无待撤回项", "当前没有可撤回的操作"));
                reply = "当前没有待撤回的操作。".into();
            }
        } else if [
            "select ",
            "with ",
            "create ",
            "insert ",
            "update ",
            "delete ",
            "alter ",
            "drop ",
            "summarize ",
            "describe ",
            "show ",
            "from ",
        ]
        .iter()
        .any(|kw| lower.starts_with(kw))
        {
            // 单次原子异步执行 SQL（不再连调两次 apply_action 互杀槽位，同时等待真实执行结果再落入对话卡）
            self.execute_omni_sql_async(input.to_string(), Some("智能查询".into()), window, cx);
            return;
        } else if let Some(tbl) = self.snapshot.focused_table.clone()
            && input == "生成统计摘要"
        {
            let sql = format!("SUMMARIZE SELECT * FROM {}", tbl.qualified_sql());
            self.execute_omni_sql_async(
                sql,
                Some(format!("{} 统计摘要", tbl.name)),
                window,
                cx,
            );
            return;
        } else if input.chars().count() <= 18
            && let Some(tbl) = self.snapshot.focused_table.clone()
            && let Some(col) = self.snapshot.sheet_page.as_ref().and_then(|p| {
                p.columns
                    .iter()
                    .find(|c| input.contains(&c.name))
                    .map(|c| c.name.clone())
            })
            && (input.contains("降序")
                || input.contains("升序")
                || input.contains("去重")
                || input.contains("分布统计"))
        {
            if input.contains("降序") {
                self.apply_action(
                    WorkbenchAction::SortByColumn {
                        column: col.clone(),
                        descending: true,
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("降序排列", &col));
                tweaks.push(InlineTweakSpan {
                    label: format!("排序 {}", col),
                    current_value: "降序".into(),
                    next_label: "改升序".into(),
                    rerun_prompt: format!("按{}升序", col),
                });
                reply = format!("已按「{}」降序排列。", col);
            } else if input.contains("升序") {
                self.apply_action(
                    WorkbenchAction::SortByColumn {
                        column: col.clone(),
                        descending: false,
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("升序排列", &col));
                tweaks.push(InlineTweakSpan {
                    label: format!("排序 {}", col),
                    current_value: "升序".into(),
                    next_label: "改降序".into(),
                    rerun_prompt: format!("按{}降序", col),
                });
                reply = format!("已按「{}」升序排列。", col);
            } else if input.contains("去重") {
                let qc = quote_ident(&col);
                let sql = format!("SELECT DISTINCT {} FROM {}", qc, tbl.qualified_sql());
                self.apply_action(
                    WorkbenchAction::ExecuteSheetSql {
                        sql,
                        summary_tag: Some(format!("{} 唯一值", col)),
                    },
                    "智能助手",
                    window,
                    cx,
                );
                traces.push(AgentStepTrace::done("唯一值提取", &col));
                reply = format!("已提取「{}」唯一值集合。", col);
            } else {
                self.request_column_profile(col.clone(), cx);
                traces.push(AgentStepTrace::done("列分布剖析", &col));
                reply = format!("已在右侧展开「{}」统计分布。", col);
            }
        } else {
            // 2. 全部自然语言分析、多步清洗、QuickJS 沙箱、跨表对账、异常诊断 => 直通 M4 流式 Agent Harness！
            self.launch_streaming_agent_turn(input.to_string(), window, cx);
            return;
        }

        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (clock_lbl, _) = format_audit_timestamp(now_sec);
        let focused_tbl_lbl = self
            .snapshot
            .focused_table
            .as_ref()
            .map(|t| t.name.clone());
        let chart = artifact.as_ref().and_then(|a| match a {
            AgentArtifact::SqlResult {
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table("查询结果可视化", headers, sample_rows),
            AgentArtifact::JsCleanResult {
                table_name,
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table(table_name, headers, sample_rows),
            AgentArtifact::JsWorkbenchResult {
                title,
                headers,
                sample_rows,
                ..
            } => infer_chart_spec_from_table(title, headers, sample_rows),
        });
        let has_art = artifact.is_some() || chart.is_some();
        let mut execution_steps = Vec::new();
        if artifact.is_some() || chart.is_some() {
            let (tool_name, label, input_code, elapsed_ms) = match &artifact {
                Some(AgentArtifact::SqlResult {
                    sql, elapsed_ms, ..
                }) => (
                    "execute_sql".to_string(),
                    "本地 SQL 极速执行".to_string(),
                    Some(sql.clone()),
                    Some(*elapsed_ms),
                ),
                Some(AgentArtifact::JsCleanResult {
                    table_name,
                    script,
                    elapsed_ms,
                    ..
                }) => (
                    "run_js_cleaning".to_string(),
                    format!("QuickJS 清洗 → {}", table_name),
                    Some(script.clone()),
                    Some(*elapsed_ms),
                ),
                Some(AgentArtifact::JsWorkbenchResult {
                    title,
                    script,
                    elapsed_ms,
                    ..
                }) => (
                    "run_js_workbench".to_string(),
                    format!("QuickJS 剧本 · {}", title),
                    Some(script.clone()),
                    Some(*elapsed_ms),
                ),
                None => (
                    "local_command".to_string(),
                    "本地分析任务".to_string(),
                    None,
                    None,
                ),
            };
            execution_steps.push(AgentExecutionStep {
                step_no: 1,
                tool_name,
                label,
                risk: aurry_proto::ToolRiskLevel::L0ReadOnly,
                ok: true,
                is_running: false,
                detail: reply.clone(),
                elapsed_ms,
                input_code,
                artifact: artifact.clone(),
                charts: chart.clone().into_iter().collect(),
            });
        }
        let turn = AgentTurnRecord {
            id: self.agent.agent_turns.len() + 1,
            prompt: input.to_string(),
            timestamp_label: clock_lbl,
            focused_table_label: focused_tbl_lbl,
            thinking: String::new(),
            response: reply.clone(),
            is_streaming: false,
            error: None,
            traces,
            execution_steps,
            artifact,
            chart,
            context_lens: None,
            airlock_diff: None,
            tweaks,
            pending_l2,
            pending_decision: None,
            pending_approval: None,
            airlock_badge: None,
            current_phase: aurry_agent::HarnessPhase::Completed,
        };
        self.agent.agent_turns.push(turn);
        self.agent.selected_agent_turn = Some(self.agent.agent_turns.len() - 1);
        self.persist_active_agent_session();
        if has_art {
            self.agent.agent_right_tab = AgentRightTab::Artifacts;
        }
        self.agent.agent_auto_follow = true;
        self.agent.agent_scroll_show_bottom_pill = false;
        self.agent.hud_reply_auto_follow = true;
        self.agent.agent_scroll_handle.scroll_to_bottom();
        self.agent.hud_reply_scroll_handle.scroll_to_bottom();

        if self.snapshot.stage != SpatialStage::AgentSpace {
            self.show_ephemeral_toast(reply, cx);
        } else {
            cx.notify();
        }
    }
}
