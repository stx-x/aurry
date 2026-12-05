//! Apple Pencil 风格悬浮对话框自动收起与丝滑缓动展开引擎
//!
//! 物理交互特征（对标 iPadOS Apple Pencil 悬浮面板）：
//! - 在数据表画布点击、滚动或空闲停顿 1.4s 后，自动以 120Hz 帧同步平滑缓动缩放并滑贴至右下角极简胶囊球；
//! - 鼠标悬停贴边胶囊球、点击、按 `⌘K`、输入文字或 AI 推送流式回复/审批卡时，瞬间丝滑展开回正中指令舱；
//! - 支持一键图钉固定（`pinned`），并严格遵循系统的「减弱动态效果」偏好。

use std::time::{Duration, Instant};

use aurry_proto::SpatialStage;
use gpui_kit::{Context, Window};

use crate::ds::motion;
use crate::latest_task::LatestTask;
use crate::workspace::AurryWorkspace;

const EXPAND_DURATION: Duration = Duration::from_millis(260);
const RETRACT_DURATION: Duration = Duration::from_millis(280);
const IDLE_DWELL_MS: u64 = 2_200;

/// 悬浮指令舱的 Apple Pencil 流体收放动画状态（收口在 `AgentDomainState` 中）
pub(crate) struct HudMotionState {
    /// 当前归一化展开度：`0.0` = 右下角极简贴边圆球/胶囊，`1.0` = 完整悬浮指令舱
    pub(crate) progress: f32,
    pub(crate) anim_from: f32,
    pub(crate) anim_target: f32,
    pub(crate) anim_started_at: Option<Instant>,
    pub(crate) anim_duration: Duration,
    pub(crate) hovered: bool,
    pub(crate) input_focused: bool,
    /// `false` = 开启 Apple Pencil 自动收起（默认）；`true` = 固定常展
    pub(crate) pinned: bool,
    pub(crate) retract_timer: LatestTask,
}

impl Default for HudMotionState {
    fn default() -> Self {
        Self {
            progress: 1.0,
            anim_from: 1.0,
            anim_target: 1.0,
            anim_started_at: None,
            anim_duration: EXPAND_DURATION,
            hovered: false,
            input_focused: false,
            pinned: false,
            retract_timer: LatestTask::new(),
        }
    }
}

impl HudMotionState {
    /// 推进一帧动画插值；若仍在进行中返回 `true`（调用方需请求下一动画帧）
    pub(crate) fn step_frame(&mut self) -> bool {
        let Some(started) = self.anim_started_at else {
            return false;
        };
        let dur_s = self.anim_duration.as_secs_f32().max(0.001);
        let raw_t = (started.elapsed().as_secs_f32() / dur_s).clamp(0.0, 1.0);
        // 展开用四次方丝滑减速（近似 Apple 临界阻尼弹簧），收起用标准三次 ease-out
        let eased = if self.anim_target > self.anim_from {
            let u = 1.0 - raw_t;
            1.0 - u * u * u * u
        } else {
            motion::ease_out(raw_t)
        };
        self.progress = (self.anim_from + (self.anim_target - self.anim_from) * eased).clamp(0.0, 1.0);
        if raw_t >= 1.0 {
            self.progress = self.anim_target;
            self.anim_started_at = None;
            false
        } else {
            true
        }
    }

    #[cfg(test)]
    pub(crate) fn is_animating(&self) -> bool {
        self.anim_started_at.is_some()
    }

    pub(crate) fn start_animation(&mut self, target: f32, reduced_motion: bool) {
        let clamped = target.clamp(0.0, 1.0);
        if (self.anim_target - clamped).abs() < 0.001 && self.anim_started_at.is_some() {
            return;
        }
        if (self.progress - clamped).abs() < 0.001 {
            self.progress = clamped;
            self.anim_target = clamped;
            self.anim_started_at = None;
            return;
        }
        let base = if clamped > self.progress {
            EXPAND_DURATION
        } else {
            RETRACT_DURATION
        };
        self.anim_from = self.progress;
        self.anim_target = clamped;
        self.anim_duration = motion::scaled_duration(base, reduced_motion);
        self.anim_started_at = Some(Instant::now());
    }
}

impl AurryWorkspace {
    /// 判断当前是否必须保持悬浮对话框展开（沉浸对话、正在输入、悬停、固定、气泡/审批/提示可见）
    pub(crate) fn hud_must_stay_expanded(&self, cx: &Context<Self>) -> bool {
        if self.snapshot.stage == SpatialStage::AgentSpace {
            return true;
        }
        if self.agent.hud_motion.pinned
            || self.agent.hud_motion.hovered
            || self.agent.hud_motion.input_focused
        {
            return true;
        }
        if !self.omni_input.read(cx).value().trim().is_empty() {
            return true;
        }
        if self.status_toast.is_some() {
            return true;
        }
        if self.agent.agent_floating_bubble_open && !self.agent.agent_turns.is_empty() {
            return true;
        }
        let has_pending_card = self.agent.agent_turns.iter().rev().any(|t| {
            t.pending_decision
                .as_ref()
                .is_some_and(|d| d.answered_choice.is_none() && d.reply_tx.lock().is_some())
                || t.pending_approval
                    .as_ref()
                    .is_some_and(|a| a.decision_receipt.is_none() && a.reply_tx.lock().is_some())
        });
        has_pending_card
    }

    /// 丝滑展开悬浮对话框（悬停、点击、`⌘K` 或重要卡片弹出时调用）
    pub(crate) fn expand_floating_hud(&mut self, cx: &mut Context<Self>) {
        self.agent.hud_motion.retract_timer.cancel();
        let reduced = self.snapshot.settings.reduced_motion;
        self.agent.hud_motion.start_animation(1.0, reduced);
        cx.notify();
    }

    /// 立即启动 Apple Pencil 丝滑收起（用于点击表格画布、滚动数据表、点击收起图标等）
    pub(crate) fn retract_floating_hud_now(&mut self, cx: &mut Context<Self>) {
        if self.hud_must_stay_expanded(cx) {
            return;
        }
        self.agent.hud_motion.retract_timer.cancel();
        let reduced = self.snapshot.settings.reduced_motion;
        self.agent.hud_motion.start_animation(0.0, reduced);
        cx.notify();
    }

    /// 空闲停顿 1.4s 后平滑自动收起（鼠标离开悬浮舱或输入框失焦时触发）
    pub(crate) fn schedule_floating_hud_auto_retract(&mut self, cx: &mut Context<Self>) {
        if self.hud_must_stay_expanded(cx) {
            return;
        }
        let gen_id = self.agent.hud_motion.retract_timer.begin().generation;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(IDLE_DWELL_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.agent.hud_motion.retract_timer.is_current(gen_id) {
                    return;
                }
                this.agent.hud_motion.retract_timer.finish(gen_id);
                if !this.hud_must_stay_expanded(cx) {
                    let reduced = this.snapshot.settings.reduced_motion;
                    this.agent.hud_motion.start_animation(0.0, reduced);
                    cx.notify();
                }
            });
        });
        self.agent.hud_motion.retract_timer.attach(gen_id, task);
    }

    /// 每帧在 `render` 中驱动动画步进，并与 GPUI 垂直同步（VSync）零空转绑定
    pub(crate) fn tick_floating_hud_animation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        let must_expand = self.hud_must_stay_expanded(cx);
        let reduced = self.snapshot.settings.reduced_motion;
        if must_expand && self.agent.hud_motion.anim_target < 0.99 {
            self.agent.hud_motion.retract_timer.cancel();
            self.agent.hud_motion.start_animation(1.0, reduced);
        }
        let still_running = self.agent.hud_motion.step_frame();
        if still_running {
            window.request_animation_frame();
        }
        self.agent.hud_motion.progress
    }
}

#[inline]
pub(crate) fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_motion_animates_smoothly_and_respects_reduced_motion() {
        let mut st = HudMotionState::default();
        assert!((st.progress - 1.0).abs() < 1e-6);
        assert!(!st.is_animating());

        st.start_animation(0.0, false);
        assert!(st.is_animating());
        assert_eq!(st.anim_duration, RETRACT_DURATION);

        // With reduced_motion, settles immediately after 1ms
        let mut st_reduced = HudMotionState::default();
        st_reduced.start_animation(0.0, true);
        assert_eq!(st_reduced.anim_duration, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(3));
        assert!(!st_reduced.step_frame());
        assert!((st_reduced.progress - 0.0).abs() < 1e-6);

        assert!((lerp_f32(46.0, 672.0, 0.0) - 46.0).abs() < 1e-6);
        assert!((lerp_f32(46.0, 672.0, 1.0) - 672.0).abs() < 1e-6);
    }
}
