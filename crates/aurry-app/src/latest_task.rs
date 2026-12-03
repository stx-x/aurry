//! `LatestTask`：「只认最新一次」的异步任务槽。
//!
//! 工作台里大量交互都是「新请求作废旧请求」：重新筛选、首行动效、取数、画像……
//! 过去每个功能都手写一组 `Option<Task<()>> + seq 计数 + 取消标志`，容易漏掉取消或过期判断。
//! `LatestTask` 把这三件事收拢为一个原语：
//!
//! - [`LatestTask::begin`]：作废旧一代（置取消标志、丢弃旧 `Task`），签发新一代票据；
//! - [`LatestTask::is_current`]：异步回调回到主线程时，用票据代号判断结果是否已过期；
//! - 槽位被 Drop 时自动取消在途任务，零孤儿任务。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::Task;

/// 某一代任务的票据：代号用于过期判断，取消标志可下传给后台线程 / DuckDB 游标
#[derive(Clone)]
pub(crate) struct LatestTicket {
    pub generation: u64,
    pub cancel: Arc<AtomicBool>,
}

impl LatestTicket {
    #[cfg(test)]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub(crate) struct LatestTask {
    generation: u64,
    running: bool,
    task: Option<Task<()>>,
    cancel: Option<Arc<AtomicBool>>,
}

impl LatestTask {
    pub fn new() -> Self {
        Self::default()
    }

    /// 作废旧一代任务并签发新一代票据
    pub fn begin(&mut self) -> LatestTicket {
        self.cancel_inner();
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.running = true;
        LatestTicket {
            generation: self.generation,
            cancel,
        }
    }

    /// 挂载本代任务句柄（句柄被替换或槽位 Drop 时，GPUI 会自动取消该 Task）
    pub fn attach(&mut self, generation: u64, task: Task<()>) {
        if generation == self.generation {
            self.task = Some(task);
        }
    }

    /// 挂载到当前代（配合先 `begin()` 取代号、后 spawn 的写法）
    pub fn attach_current(&mut self, task: Task<()>) {
        self.task = Some(task);
    }

    /// 开启新一代并直接挂载任务（不需要代号做过期判断的场景）
    pub fn replace(&mut self, task: Task<()>) -> u64 {
        let generation = self.begin().generation;
        self.task = Some(task);
        generation
    }

    /// 结果是否仍属于最新一代
    pub fn is_current(&self, generation: u64) -> bool {
        self.running && generation == self.generation
    }

    /// 本代任务自然结束：保留代号（迟到的回调依旧会被判定为过期）。
    /// 不在此处丢弃 `Task` 句柄——该方法常在任务自身的回调里调用，句柄留到下一代开始时再释放。
    pub fn finish(&mut self, generation: u64) {
        if generation == self.generation {
            self.running = false;
            self.cancel = None;
        }
    }

    /// 主动取消在途任务；返回此前是否确有任务在运行
    pub fn cancel(&mut self) -> bool {
        let was_running = self.running;
        self.cancel_inner();
        self.generation = self.generation.wrapping_add(1);
        was_running
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// 当前代号（可用作动画 / 元素 id 的唯一键）
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn cancel_inner(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.task = None;
        self.running = false;
    }
}

impl Drop for LatestTask {
    fn drop(&mut self) {
        self.cancel_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_generation_cancels_previous_and_marks_it_stale() {
        let mut slot = LatestTask::new();
        let first = slot.begin();
        assert!(slot.is_current(first.generation));
        assert!(!first.is_cancelled());

        let second = slot.begin();
        assert!(first.is_cancelled(), "旧一代必须收到取消信号");
        assert!(!slot.is_current(first.generation), "旧一代结果必须判定为过期");
        assert!(slot.is_current(second.generation));
    }

    #[test]
    fn finish_keeps_late_callbacks_stale_and_cancel_reports_running_state() {
        let mut slot = LatestTask::new();
        let t = slot.begin();
        slot.finish(t.generation);
        assert!(!slot.is_running());
        assert!(!slot.is_current(t.generation), "结束后的迟到回调不应再生效");
        assert!(!t.is_cancelled(), "自然结束不应误报取消");
        assert!(!slot.cancel(), "没有在途任务时取消应返回 false");

        let t2 = slot.begin();
        assert!(slot.cancel());
        assert!(t2.is_cancelled());
        assert!(!slot.is_current(t2.generation));
    }

    #[test]
    fn finishing_a_stale_generation_does_not_touch_the_current_one() {
        let mut slot = LatestTask::new();
        let old = slot.begin();
        let cur = slot.begin();
        slot.finish(old.generation);
        assert!(slot.is_running());
        assert!(slot.is_current(cur.generation));
    }

    #[test]
    fn dropping_the_slot_cancels_in_flight_work() {
        let ticket = {
            let mut slot = LatestTask::new();
            slot.begin()
        };
        assert!(ticket.is_cancelled());
    }
}
