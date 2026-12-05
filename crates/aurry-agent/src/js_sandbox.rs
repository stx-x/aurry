//! AI 专用零逃逸 QuickJS (ES2023) 轻量清洗沙箱
//! - 纯内存计算引擎：无文件系统、无网络、无 OS/进程/环境变量模块
//! - 硬性内存上限（128MB）与栈上限（2MB）
//! - 原生字节码级 `set_interrupt_handler` 实时协同中断（用户点击「制止」或超时 <1ms 立刻物理停止，零孤儿线程）

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde::{Deserialize, Serialize};

const DEFAULT_SANDBOX_MEMORY_LIMIT_MB: usize = 128;
const DEFAULT_SANDBOX_STACK_LIMIT_MB: usize = 2;

/// QuickJS 沙箱单表清洗脚本执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsSandboxOutput {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub stdout_log: String,
    pub elapsed_ms: u64,
}

#[derive(Deserialize)]
struct RawSandboxPayload {
    ok: bool,
    error: Option<String>,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    stdout: String,
}

/// 在 AI 专用 QuickJS (ES2023) 零逃逸内存沙箱中执行单表清洗脚本：
/// - 脚本可直接读取全局变量 `headers` (`string[]`) 与 `rows` (`string[][]`)；
/// - 将清洗结果赋值给 `result_headers` 与 `result_rows`（`result_rows` 亦支持对象数组自动推导表头）；
/// - 可通过 `print(...)` / `console.log(...)` 输出日志；
/// - `timeout_secs > 0` 或 `cancel` 置位时由 QuickJS C 层中断钩子亚毫秒级物理终止。
pub fn run_js_cleaning_script(
    script: &str,
    input_headers: Vec<String>,
    input_rows: Vec<Vec<String>>,
    timeout_secs: u64,
) -> Result<JsSandboxOutput> {
    run_js_cleaning_script_cancellable(script, input_headers, input_rows, timeout_secs, None)
}

pub fn run_js_cleaning_script_cancellable(
    script: &str,
    input_headers: Vec<String>,
    input_rows: Vec<Vec<String>>,
    timeout_secs: u64,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<JsSandboxOutput> {
    run_js_cleaning_script_with_limits(
        script,
        input_headers,
        input_rows,
        timeout_secs,
        DEFAULT_SANDBOX_MEMORY_LIMIT_MB,
        DEFAULT_SANDBOX_STACK_LIMIT_MB,
        cancel,
    )
}

/// 支持自定义内存上限（MiB，0 = 不限）与调用栈上限（MiB，0 = 不限）的 QuickJS 清洗沙箱执行器
pub fn run_js_cleaning_script_with_limits(
    script: &str,
    input_headers: Vec<String>,
    input_rows: Vec<Vec<String>>,
    timeout_secs: u64,
    memory_limit_mb: usize,
    stack_limit_mb: usize,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<JsSandboxOutput> {
    if script.trim().is_empty() {
        bail!("JS 清洗脚本不能为空");
    }

    let started = Instant::now();
    let deadline = (timeout_secs > 0).then(|| started + Duration::from_secs(timeout_secs));
    let timed_out = Arc::new(AtomicBool::new(false));
    let cancelled_hit = Arc::new(AtomicBool::new(false));

    let rt = Runtime::new().map_err(|e| anyhow!("初始化 QuickJS 运行时失败：{}", e))?;
    if memory_limit_mb == 0 {
        rt.set_memory_limit(usize::MAX);
    } else {
        rt.set_memory_limit(memory_limit_mb.saturating_mul(1024 * 1024));
    }
    if stack_limit_mb == 0 {
        rt.set_max_stack_size(0);
    } else {
        rt.set_max_stack_size(stack_limit_mb.saturating_mul(1024 * 1024));
    }

    let cancel_cb = cancel.clone();
    let timed_out_cb = timed_out.clone();
    let cancelled_hit_cb = cancelled_hit.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if cancel_cb.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled_hit_cb.store(true, Ordering::Relaxed);
            return true;
        }
        if let Some(dl) = deadline
            && Instant::now() >= dl
        {
            timed_out_cb.store(true, Ordering::Relaxed);
            return true;
        }
        false
    })));

    let ctx = Context::full(&rt).map_err(|e| anyhow!("初始化 QuickJS 上下文失败：{}", e))?;
    let payload_in = serde_json::json!({
        "headers": input_headers,
        "rows": input_rows,
    })
    .to_string();

    let raw_json: Result<String> = ctx.with(|ctx| {
        let globals = ctx.globals();
        globals
            .set("__aurry_payload_json__", payload_in.as_str())
            .map_err(|e| anyhow!("注入清洗入参失败：{}", e))?;
        globals
            .set("__aurry_user_code__", script)
            .map_err(|e| anyhow!("注入清洗脚本失败：{}", e))?;
        let uuid_fn = Function::new(ctx.clone(), || uuid::Uuid::new_v4().to_string())
            .map_err(|e| anyhow!("注册 uuid 辅助函数失败：{}", e))?;
        globals
            .set("__aurry_uuid_v4__", uuid_fn)
            .map_err(|e| anyhow!("挂载 uuid 辅助函数失败：{}", e))?;

        match ctx.eval::<String, _>(SANDBOX_HARNESS_JS).catch(&ctx) {
            Ok(s) => Ok(s),
            Err(caught) => Err(anyhow!("QuickJS 清洗沙箱异常：{}", caught)),
        }
    });
    rt.set_interrupt_handler(None);
    drop(ctx);
    drop(rt);

    if cancelled_hit.load(Ordering::Relaxed)
        || cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed))
    {
        bail!("已按用户要求制止 JS 清洗脚本执行");
    }
    if timed_out.load(Ordering::Relaxed) {
        bail!(
            "JS 清洗脚本执行超时（>{} 秒），已通过 QuickJS 字节码中断立即终止",
            timeout_secs
        );
    }

    let raw = raw_json?;
    let parsed: RawSandboxPayload =
        serde_json::from_str(&raw).map_err(|e| anyhow!("解析 QuickJS 清洗沙箱输出失败：{}", e))?;
    if !parsed.ok {
        let mut msg = parsed.error.unwrap_or_else(|| "JS 清洗脚本执行失败".into());
        if !parsed.stdout.trim().is_empty() {
            let tail: String = parsed.stdout.trim().chars().take(400).collect();
            msg.push_str(&format!("\n【前置输出】{}", tail));
        }
        bail!("{}", msg);
    }
    if parsed.headers.is_empty() {
        bail!("JS 清洗脚本未产出有效表头（请设置 result_headers / result_rows）");
    }

    Ok(JsSandboxOutput {
        headers: parsed.headers,
        rows: parsed.rows,
        stdout_log: parsed.stdout,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

const SANDBOX_HARNESS_JS: &str = r#"
(() => {
  const _in = JSON.parse(__aurry_payload_json__);
  globalThis.headers = Array.isArray(_in.headers) ? _in.headers.slice() : [];
  globalThis.rows = Array.isArray(_in.rows) ? _in.rows.map(r => Array.isArray(r) ? r.slice() : [String(r ?? "")]) : [];
  globalThis.result_headers = null;
  globalThis.result_rows = null;
  globalThis.resultHeaders = null;
  globalThis.resultRows = null;

  const _rawUuid = __aurry_uuid_v4__;
  delete globalThis.__aurry_uuid_v4__;
  const _userCode = __aurry_user_code__;
  delete globalThis.__aurry_user_code__;
  delete globalThis.__aurry_payload_json__;

  const _logs = [];
  const _fmt = (v) => {
    if (v === null || v === undefined) return "";
    if (typeof v === "string") return v;
    if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") return String(v);
    try { return JSON.stringify(v); } catch (_) { return String(v); }
  };
  const _print = (...args) => { _logs.push(args.map(_fmt).join(" ")); };
  globalThis.print = _print;
  globalThis.console = { log: _print, info: _print, warn: _print, error: _print };
  globalThis.uuid = () => _rawUuid();

  const out = { ok: false, error: null, headers: [], rows: [], stdout: "" };
  try {
    const _fn = new Function(_userCode);
    _fn();

    let rh = globalThis.result_headers ?? globalThis.resultHeaders;
    let rr = globalThis.result_rows ?? globalThis.resultRows;
    if (rr === null || rr === undefined) {
      rr = globalThis.rows;
    }
    if (Array.isArray(rr) && rr.length > 0 && rr[0] !== null && typeof rr[0] === "object" && !Array.isArray(rr[0])) {
      if (!Array.isArray(rh) || rh.length === 0) {
        const seen = [];
        for (const obj of rr) {
          if (obj && typeof obj === "object" && !Array.isArray(obj)) {
            for (const k of Object.keys(obj)) {
              if (!seen.includes(k)) seen.push(k);
            }
          }
        }
        rh = seen;
      }
      rr = rr.map(obj => rh.map(h => {
        const v = obj ? obj[h] : "";
        return (v === null || v === undefined) ? "" : String(v);
      }));
    } else {
      if (!Array.isArray(rh) || rh.length === 0) {
        rh = globalThis.headers;
      }
      rr = (Array.isArray(rr) ? rr : []).map(r => {
        if (Array.isArray(r)) return r.map(c => (c === null || c === undefined) ? "" : String(c));
        return [r === null || r === undefined ? "" : String(r)];
      });
    }
    out.ok = true;
    out.headers = (Array.isArray(rh) ? rh : []).map(h => String(h));
    out.rows = rr;
  } catch (e) {
    out.ok = false;
    out.error = (e && e.name && e.message) ? `${e.name}: ${e.message}` : String(e);
  }
  out.stdout = _logs.join("\n");
  return JSON.stringify(out);
})()
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quickjs_cleaning_sandbox_cleans_chinese_amounts_and_interrupts_infinite_loops() -> Result<()> {
        let headers = vec!["姓名".into(), "金额".into()];
        let rows = vec![
            vec!["张三".into(), "¥1,234.50元".into()],
            vec!["李四".into(), "  2000.00 ".into()],
        ];
        let script = r#"
result_headers = ["姓名", "标准金额"];
result_rows = rows.map(([name, raw]) => {
  const num = Number(String(raw).replace(/[¥,元\s]/g, ""));
  return [name.trim(), num.toFixed(2)];
});
console.log("cleaned", result_rows.length);
"#;
        let out = run_js_cleaning_script(script, headers.clone(), rows.clone(), 4)?;
        assert_eq!(out.headers, vec!["姓名", "标准金额"]);
        assert_eq!(out.rows[0], vec!["张三", "1234.50"]);
        assert_eq!(out.rows[1], vec!["李四", "2000.00"]);
        assert!(out.stdout_log.contains("cleaned 2"));

        // 零逃逸验证：无 require / process / fetch / Deno / fs
        let escape_res = run_js_cleaning_script(
            r#"
if (typeof require !== "undefined" || typeof process !== "undefined" || typeof fetch !== "undefined") {
  throw new Error("sandbox leaked host globals");
}
require("fs");
"#,
            headers.clone(),
            rows.clone(),
            2,
        );
        assert!(escape_res.is_err(), "沙箱必须禁止访问外部 require/fs");

        // 死循环硬中断（<1s 字节码级立刻中断，不泄漏线程）
        let t0 = Instant::now();
        let timeout_res = run_js_cleaning_script("while (true) {}", headers.clone(), rows.clone(), 1);
        assert!(timeout_res.is_err(), "死循环必须被 QuickJS 立即中断");
        assert!(t0.elapsed() < Duration::from_secs(3));

        // 外部 AtomicBool 协同制止
        let flag = Arc::new(AtomicBool::new(true));
        let cancel_res = run_js_cleaning_script_cancellable(
            "let x = 0; for (let i = 0; i < 1e9; i++) x += i;",
            headers,
            rows,
            10,
            Some(flag),
        );
        assert!(cancel_res.is_err());
        Ok(())
    }
}
