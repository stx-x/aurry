//! 工作区 · 星轨多会话并发调度、后台持久化与沉浸式滚动锚点还原

use std::sync::Arc;
use std::time::{Duration, Instant};

use aurry_agent::AgentSessionState;
use gpui_kit::*;
use parking_lot::Mutex;

use crate::agent_view::{AgentSessionRecord, AgentTurnRecord};
use crate::workspace::AurryWorkspace;

impl AurryWorkspace {
    pub(crate) fn is_active_session_running(&self) -> bool {
        self.agent
            .running_sessions
            .contains_key(&self.agent.active_agent_session_uid)
            || self.agent.local_recipe_cancel.is_some()
    }

    pub(crate) fn is_session_running(&self, uid: &str) -> bool {
        self.agent.running_sessions.contains_key(uid)
    }

    pub(crate) fn active_session_started_at(&self) -> Option<Instant> {
        self.agent
            .running_sessions
            .get(&self.agent.active_agent_session_uid)
            .map(|r| r.started_at)
    }

    pub(crate) fn background_running_count(&self) -> usize {
        self.agent
            .running_sessions
            .keys()
            .filter(|uid| *uid != &self.agent.active_agent_session_uid)
            .count()
    }

    pub(crate) fn session_has_pending_interaction(turns: &[AgentTurnRecord]) -> bool {
        turns.iter().any(|t| {
            t.pending_decision
                .as_ref()
                .is_some_and(|d| d.answered_choice.is_none() && d.reply_tx.lock().is_some())
                || t.pending_approval
                    .as_ref()
                    .is_some_and(|a| a.decision_receipt.is_none() && a.reply_tx.lock().is_some())
        })
    }

    pub(crate) fn background_pending_interaction_count(&self) -> usize {
        self.agent
            .agent_sessions
            .iter()
            .filter(|s| Self::session_has_pending_interaction(&s.turns))
            .count()
    }

    pub(crate) fn session_turn_mut(
        &mut self,
        session_uid: &str,
        turn_id: usize,
    ) -> Option<&mut AgentTurnRecord> {
        if self.agent.active_agent_session_uid == session_uid {
            self.agent.agent_turns.iter_mut().find(|t| t.id == turn_id)
        } else {
            self.agent
                .agent_sessions
                .iter_mut()
                .find(|s| s.session_uid == session_uid)
                .and_then(|s| s.turns.iter_mut().find(|t| t.id == turn_id))
        }
    }

    pub(crate) fn persist_session_by_uid(&self, session_uid: &str) {
        if self.agent.active_agent_session_uid == session_uid {
            self.persist_active_agent_session();
            return;
        }
        let Some(sess) = self
            .agent
            .agent_sessions
            .iter()
            .find(|s| s.session_uid == session_uid)
        else {
            return;
        };
        if sess.turns.is_empty() {
            return;
        }
        let Ok(turns_json) = serde_json::to_string(&sess.turns) else {
            return;
        };
        let brain_json = serde_json::to_string(&*sess.session_state.lock())
            .unwrap_or_else(|_| "{}".to_string());
        let rec = aurry_proto::PersistedAgentSessionRecord {
            session_id: sess.session_uid.clone(),
            workspace_key: sess.workspace_key.clone(),
            workspace_label: sess.workspace_label.clone(),
            title: sess.title.clone(),
            updated_ts: chrono::Utc::now().timestamp(),
            updated_label: sess.updated_label.clone(),
            turn_count: sess.turns.len(),
            turns_json,
            brain_json,
        };
        self.kernel.save_agent_conversation_async(rec);
    }

    /// 离开沉浸对话或切出会话前捕获当前精确滚动位置与吸底状态（切回时毫秒还原，零突兀回顶）
    pub(crate) fn capture_agent_scroll_anchor(&mut self) {
        let max_y = f32::from(self.agent.agent_scroll_handle.max_offset().y);
        let off_y = f32::from(self.agent.agent_scroll_handle.offset().y);
        if max_y > 1.0 {
            let dist = (max_y + off_y).max(0.0);
            self.agent.saved_scroll_y = Some(off_y);
            self.agent.agent_auto_follow = dist <= 56.0;
        }
    }

    /// 切回沉浸对话或切入目标会话后**首帧同步**设好滚动锚点（GPUI 在首帧 layout/prepaint 直接定位，彻底消除先见第1轮再闪跳到底部的视觉闪烁）
    pub(crate) fn schedule_agent_scroll_restore(&mut self, cx: &mut Context<Self>) {
        if self.agent.agent_turns.is_empty() {
            self.agent.pending_scroll_restore = false;
            return;
        }
        let force_bottom = self.agent.agent_auto_follow
            || Self::session_has_pending_interaction(&self.agent.agent_turns);
        if force_bottom {
            self.agent.agent_scroll_handle.scroll_to_bottom();
            self.agent.agent_scroll_show_bottom_pill = false;
            self.agent.unread_while_scrolled = false;
            self.agent.selected_agent_turn = self.agent.agent_turns.len().checked_sub(1);
            self.agent.pending_scroll_restore = false;
            return;
        }
        if let Some(saved_y) = self.agent.saved_scroll_y {
            let max_y = f32::from(self.agent.agent_scroll_handle.max_offset().y);
            let target_y = if max_y > 1.0 {
                saved_y.clamp(-max_y, 0.0)
            } else {
                saved_y.min(0.0)
            };
            self.agent
                .agent_scroll_handle
                .set_offset(point(px(0.0), px(target_y)));
            if max_y > 1.0 {
                let dist = (max_y + target_y).max(0.0);
                self.agent.agent_scroll_show_bottom_pill = dist > 96.0;
                self.agent.pending_scroll_restore = false;
                return;
            }
            // 仅当首次挂载容器尚未测出 max_y 时，做一次轻量夹紧校准（绝不回顶闪动）
            self.agent.pending_scroll_restore = true;
            self.tasks.agent_scroll_restore_slot.replace(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                let _ = this.update(cx, |this, cx| this.apply_agent_scroll_restore(cx));
            }));
        } else {
            self.agent.pending_scroll_restore = false;
        }
    }

    fn apply_agent_scroll_restore(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.agent.pending_scroll_restore {
            return true;
        }
        if self.agent.agent_turns.is_empty() {
            self.agent.pending_scroll_restore = false;
            return true;
        }
        let max_y = f32::from(self.agent.agent_scroll_handle.max_offset().y);
        let force_bottom = self.agent.agent_auto_follow
            || Self::session_has_pending_interaction(&self.agent.agent_turns);
        if force_bottom {
            self.agent.agent_scroll_handle.scroll_to_bottom();
            self.agent.agent_scroll_show_bottom_pill = false;
            self.agent.unread_while_scrolled = false;
            self.agent.selected_agent_turn = self.agent.agent_turns.len().checked_sub(1);
            if max_y > 1.0 {
                self.agent.pending_scroll_restore = false;
                cx.notify();
                return true;
            }
            cx.notify();
            return false;
        }
        if let Some(saved_y) = self.agent.saved_scroll_y {
            if max_y > 1.0 {
                let clamped = saved_y.clamp(-max_y, 0.0);
                self.agent
                    .agent_scroll_handle
                    .set_offset(point(px(0.0), px(clamped)));
                let dist = (max_y + clamped).max(0.0);
                self.agent.agent_scroll_show_bottom_pill = dist > 96.0;
                self.agent.pending_scroll_restore = false;
                cx.notify();
                return true;
            }
            return false;
        }
        self.agent.pending_scroll_restore = false;
        true
    }

    /// 永久删除某条已归档的历史沉浸式星轨会话（若在后台运行则仅停止该会话）
    pub(crate) fn delete_archived_agent_session(
        &mut self,
        target_id: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(pos) = self.agent.agent_sessions.iter().position(|s| s.id == target_id) {
            let removed = self.agent.agent_sessions.remove(pos);
            if let Some(running) = self.agent.running_sessions.remove(&removed.session_uid) {
                running.cancel.cancel();
            }
            self.kernel
                .delete_agent_conversation_async(removed.session_uid);
            cx.notify();
        }
    }

    /// 开启全新星轨会话（后台正在运行的原对话继续无损推演，绝不打断！）
    pub(crate) fn start_new_agent_session(&mut self, cx: &mut Context<Self>) {
        self.capture_agent_scroll_anchor();
        let prev_was_running = self.is_active_session_running();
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
            let turns = std::mem::take(&mut self.agent.agent_turns);
            let prev_state = std::mem::replace(
                &mut self.agent.agent_session_state,
                Arc::new(Mutex::new(AgentSessionState::new())),
            );
            let (cur_key, cur_label) =
                Self::workspace_key_and_label(&self.snapshot.workspace_kind);
            let prev_uid = std::mem::replace(
                &mut self.agent.active_agent_session_uid,
                format!("sess_{}", uuid::Uuid::new_v4().simple()),
            );
            let prev_ws_key =
                std::mem::replace(&mut self.agent.active_agent_session_ws_key, cur_key);
            let prev_ws_label =
                std::mem::replace(&mut self.agent.active_agent_session_ws_label, cur_label);
            self.agent.agent_sessions.push(AgentSessionRecord {
                id: sid,
                session_uid: prev_uid,
                workspace_key: prev_ws_key,
                workspace_label: prev_ws_label,
                title,
                updated_label,
                turns,
                session_state: prev_state,
                saved_scroll_y: self.agent.saved_scroll_y,
                auto_follow: self.agent.agent_auto_follow,
            });
            if self.agent.agent_sessions.len() > 48 {
                self.agent.agent_sessions.remove(0);
            }
        } else {
            let (cur_key, cur_label) =
                Self::workspace_key_and_label(&self.snapshot.workspace_kind);
            self.agent.active_agent_session_uid = format!("sess_{}", uuid::Uuid::new_v4().simple());
            self.agent.active_agent_session_ws_key = cur_key;
            self.agent.active_agent_session_ws_label = cur_label;
            self.agent.agent_session_state = Arc::new(Mutex::new(AgentSessionState::new()));
        }
        self.agent.selected_agent_turn = None;
        self.agent.agent_thinking_expanded.clear();
        self.agent.selected_artifact_step.clear();
        self.agent.agent_session_menu_open = false;
        self.agent.agent_auto_follow = true;
        self.agent.saved_scroll_y = None;
        self.agent.unread_while_scrolled = false;
        self.agent.agent_scroll_show_bottom_pill = false;
        let toast = if prev_was_running {
            "已开启新会话（原对话仍在后台并发推演中）"
        } else {
            "已开启全新星轨会话（原对话已永久保存）"
        };
        self.show_ephemeral_toast(toast, cx);
        cx.notify();
    }

}
