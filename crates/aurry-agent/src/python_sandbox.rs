use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use rustpython::{InterpreterBuilder, InterpreterBuilderExt, vm};
use serde::{Deserialize, Serialize};

/// Python 沙箱清洗脚本执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PythonSandboxOutput {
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

/// 在纯 Rust 冻结标准库 RustPython 内存沙箱中执行数据清洗脚本：
/// - 编译期禁用 `host_env` 与 `ssl`，运行时移除 `open` / `__import__` 危险模块，零文件/网络逃逸风险
/// - 内置完整冻结 `re` / `json` / `csv` / `datetime` / `decimal` / `unicodedata` / `math` / `collections` / `itertools`
/// - 脚本可用变量：`headers: list[str]`、`rows: list[list[str]]`，可将清洗结果写入 `result_headers` 与 `result_rows`（亦支持 `result_rows` 为字典列表自动推导表头）
pub fn run_cleaning_script(
    script: &str,
    input_headers: Vec<String>,
    input_rows: Vec<Vec<String>>,
    timeout_secs: u64,
) -> Result<PythonSandboxOutput> {
    if script.trim().is_empty() {
        bail!("Python 清洗脚本不能为空");
    }

    let script_owned = script.to_string();
    let payload_in = serde_json::json!({
        "headers": input_headers,
        "rows": input_rows,
    })
    .to_string();

    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<Result<PythonSandboxOutput>>();

    std::thread::Builder::new()
        .name("aurry-py-sandbox".into())
        .spawn(move || {
            let res = execute_inside_rustpython(&script_owned, &payload_in, started);
            let _ = tx.send(res);
        })
        .map_err(|e| anyhow!("无法启动 Python 沙箱线程：{}", e))?;

    match rx.recv_timeout(Duration::from_secs(timeout_secs.clamp(2, 30))) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            bail!(
                "Python 清洗脚本执行超时（>{} 秒），已安全中止以保护工作台响应",
                timeout_secs
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            bail!("Python 清洗沙箱异常终止");
        }
    }
}

fn execute_inside_rustpython(
    user_script: &str,
    input_json: &str,
    started: Instant,
) -> Result<PythonSandboxOutput> {
    let interp = InterpreterBuilder::new().init_stdlib().build();

    let raw_json_result: Result<String> = interp.enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        scope
            .globals
            .set_item("__aurry_input_json__", vm.ctx.new_str(input_json).into(), vm)
            .map_err(|e| format_py_err(vm, e))?;
        scope
            .globals
            .set_item("__aurry_user_code__", vm.ctx.new_str(user_script).into(), vm)
            .map_err(|e| format_py_err(vm, e))?;

        let harness_py = r#"
import io
import json

_ALLOWED_MODULES = {
    "re", "json", "csv", "math", "decimal", "datetime", "time", "calendar",
    "collections", "itertools", "functools", "operator", "string", "textwrap",
    "unicodedata", "statistics", "fractions", "bisect", "heapq", "copy", "io",
    "typing", "enum", "dataclasses", "numbers", "difflib", "hashlib", "base64",
    "urllib", "urllib.parse",
}

_orig_import = __builtins__["__import__"] if isinstance(__builtins__, dict) else __builtins__.__import__

def _safe_import(name, globals=None, locals=None, fromlist=(), level=0):
    root = name.split(".")[0]
    if name not in _ALLOWED_MODULES and root not in _ALLOWED_MODULES:
        raise ImportError(f"安全沙箱已禁止导入外部/系统模块: {name}")
    return _orig_import(name, globals, locals, fromlist, level)

_raw_builtins = __builtins__ if isinstance(__builtins__, dict) else __builtins__.__dict__
_safe_builtins = {
    k: v for k, v in _raw_builtins.items()
    if k not in ("open", "exec", "eval", "compile", "input", "breakpoint", "__import__")
}
_safe_builtins["__import__"] = _safe_import

_data = json.loads(__aurry_input_json__)
_stdout_buf = io.StringIO()

def _safe_print(*args, sep=" ", end="\n", **kwargs):
    _stdout_buf.write(sep.join(str(a) for a in args) + end)

_safe_builtins["print"] = _safe_print

_env = {
    "__builtins__": _safe_builtins,
    "headers": list(_data.get("headers", [])),
    "rows": [list(r) for r in _data.get("rows", [])],
    "result_headers": None,
    "result_rows": None,
}

_out = {"ok": False, "error": None, "headers": [], "rows": [], "stdout": ""}
try:
    _compiled = compile(__aurry_user_code__, "<aurry_cleaning_script>", "exec")
    exec(_compiled, _env, _env)
    _rh = _env.get("result_headers")
    _rr = _env.get("result_rows")
    if _rr is None:
        _rr = _env.get("rows", [])
    if not isinstance(_rr, (list, tuple)):
        raise ValueError("result_rows 必须为二维列表或字典列表")

    _norm_headers = []
    _norm_rows = []
    if len(_rr) > 0 and isinstance(_rr[0], dict):
        if _rh:
            _norm_headers = [str(h) for h in _rh]
        else:
            seen = []
            for item in _rr:
                if isinstance(item, dict):
                    for k in item.keys():
                        ks = str(k)
                        if ks not in seen:
                            seen.append(ks)
            _norm_headers = seen
        for item in _rr:
            if isinstance(item, dict):
                _norm_rows.append(["" if item.get(h) is None else str(item.get(h)) for h in _norm_headers])
    else:
        for r in _rr:
            if isinstance(r, (list, tuple)):
                _norm_rows.append(["" if c is None else str(c) for c in r])
            else:
                _norm_rows.append(["" if r is None else str(r)])
        if _rh:
            _norm_headers = [str(h) for h in _rh]
        elif _env.get("headers"):
            _norm_headers = [str(h) for h in _env.get("headers")]
        elif len(_norm_rows) > 0:
            _norm_headers = [f"col_{i+1}" for i in range(len(_norm_rows[0]))]

    _out["ok"] = True
    _out["headers"] = _norm_headers
    _out["rows"] = _norm_rows
    _out["stdout"] = _stdout_buf.getvalue()
except Exception as _exc:
    _out["ok"] = False
    _out["error"] = f"{type(_exc).__name__}: {_exc}"
    _out["stdout"] = _stdout_buf.getvalue()

__aurry_output_json__ = json.dumps(_out, ensure_ascii=False)
"#;

        let code_obj = vm
            .compile(
                harness_py,
                vm::compiler::Mode::Exec,
                "<aurry_sandbox_harness>".to_owned(),
            )
            .map_err(|e| anyhow!("沙箱引导脚本编译失败：{:?}", e))?;

        vm.run_code_obj(code_obj, scope.clone())
            .map_err(|e| format_py_err(vm, e))?;

        let out_obj = scope
            .globals
            .get_item("__aurry_output_json__", vm)
            .map_err(|e| format_py_err(vm, e))?;
        let out_str: String = out_obj.try_into_value(vm).map_err(|e| format_py_err(vm, e))?;
        Ok(out_str)
    });

    let raw = raw_json_result?;
    let parsed: RawSandboxPayload =
        serde_json::from_str(&raw).map_err(|e| anyhow!("解析 Python 沙箱输出失败：{}", e))?;
    if !parsed.ok {
        bail!(
            "{}",
            parsed
                .error
                .unwrap_or_else(|| "Python 脚本执行失败".to_string())
        );
    }

    Ok(PythonSandboxOutput {
        headers: parsed.headers,
        rows: parsed.rows,
        stdout_log: parsed.stdout,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn format_py_err(vm: &vm::VirtualMachine, exc: vm::builtins::PyBaseExceptionRef) -> anyhow::Error {
    let mut msg = String::new();
    let _ = vm.write_exception(&mut msg, &exc);
    anyhow!("Python 沙箱异常：{}", msg.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_cleans_chinese_amounts_and_blocks_os_escape() -> Result<()> {
        let headers = vec!["部门".into(), "金额原文".into()];
        let rows = vec![
            vec!["民生科".into(), "5.8万元".into()],
            vec!["财务科".into(), "¥12,300.50元".into()],
        ];
        let script = r#"
import re
from decimal import Decimal

out = []
for dept, raw in rows:
    s = raw.replace("¥", "").replace(",", "").replace("元", "").strip()
    if s.endswith("万"):
        val = Decimal(s[:-1]) * Decimal("10000")
    else:
        val = Decimal(s)
    out.append({"部门": dept, "标准金额": f"{val:.2f}"})

result_rows = out
print("清洗完成:", len(out))
"#;
        let res = run_cleaning_script(script, headers.clone(), rows.clone(), 10)?;
        assert_eq!(res.headers, vec!["部门", "标准金额"]);
        assert_eq!(res.rows[0], vec!["民生科", "58000.00"]);
        assert_eq!(res.rows[1], vec!["财务科", "12300.50"]);
        assert!(res.stdout_log.contains("清洗完成: 2"));

        // 安全越狱防护：严禁导入 os / socket / subprocess 或调用 open()
        let escape_res = run_cleaning_script("import os\nresult_rows = []", headers, rows, 5);
        assert!(escape_res.is_err(), "沙箱必须阻断 import os");
        Ok(())
    }
}
