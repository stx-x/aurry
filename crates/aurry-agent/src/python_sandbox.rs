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

    if timeout_secs == 0 {
        return rx
            .recv()
            .map_err(|_| anyhow!("Python 清洗沙箱异常终止"))?;
    }
    match rx.recv_timeout(Duration::from_secs(timeout_secs)) {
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

/// 纯计算零逃逸安全标准库注入垫片：
/// RustPython 在编译期故意禁用 `host_env`（物理根除 `os`/`posix`/`socket`/`subprocess`），
/// 但 Python 标准库自带的 `random.py` / `uuid.py` / `secrets.py` 顶层依赖 `import os`（仅用于熵源）。
/// 本垫片在保持「零 OS / 零文件 / 零网络」物理隔离的前提下，通过 Rust 注入真随机种子并向 `sys.modules`
/// 注册完整兼容的 `random`、`uuid`、`secrets` 模块，使造数、抽样、蒙特卡洛、UUID 生成 100% 开箱即用！
pub(crate) const SANDBOX_SAFE_STDLIB_SHIMS_PY: &str = r#"
import sys as _sys
import types as _types
import math as _math
import hashlib as _hashlib
import base64 as _base64
import hmac as _hmac

def _install_safe_entropy_modules(seed_int):
    # 1. random（完整兼容 Python 标准库 random 常用 API，基于高性能 64-bit SplitMix64 + xoshiro256**）
    _rand_mod = _types.ModuleType("random")
    _M64 = (1 << 64) - 1

    class Random:
        def __init__(self, x=None):
            self._s = [0, 0, 0, 0]
            self._gauss_next = None
            self.seed(seed_int if x is None else x)

        def seed(self, a=None, version=2):
            self._gauss_next = None
            if a is None:
                z = seed_int & _M64
            elif isinstance(a, int):
                z = a & _M64
            else:
                digest = _hashlib.sha256(str(a).encode("utf-8")).digest()
                z = int.from_bytes(digest[:8], "big")
            st = []
            for _ in range(4):
                z = (z + 0x9E3779B97F4A7C15) & _M64
                t = z
                t = ((t ^ (t >> 30)) * 0xBF58476D1CE4E5B9) & _M64
                t = ((t ^ (t >> 27)) * 0x94D049BB133111EB) & _M64
                t = (t ^ (t >> 31)) & _M64
                st.append(t or 1)
            self._s = st

        def _next64(self):
            s = self._s
            x = (s[1] * 5) & _M64
            result = ((((x << 7) | (x >> 57)) & _M64) * 9) & _M64
            t = (s[1] << 17) & _M64
            s[2] ^= s[0]
            s[3] ^= s[1]
            s[1] ^= s[2]
            s[0] ^= s[3]
            s[2] ^= t
            s[3] = ((s[3] << 45) | (s[3] >> 19)) & _M64
            return result

        def getrandbits(self, k):
            if k < 0:
                raise ValueError("number of bits must be non-negative")
            if k == 0:
                return 0
            out = 0
            rem = k
            while rem > 0:
                take = 64 if rem >= 64 else rem
                v = self._next64() >> (64 - take)
                out = (out << take) | v
                rem -= take
            return out

        def randbytes(self, n):
            return self.getrandbits(n * 8).to_bytes(n, "big") if n > 0 else b""

        def random(self):
            return (self._next64() >> 11) * (1.0 / 9007199254740992.0)

        def uniform(self, a, b):
            return a + (b - a) * self.random()

        def triangular(self, low=0.0, high=1.0, mode=None):
            u = self.random()
            c = 0.5 if mode is None else (mode - low) / (high - low) if high != low else 0.5
            if u > c:
                u = 1.0 - u
                c = 1.0 - c
                low, high = high, low
            return low + (high - low) * _math.sqrt(u * c)

        def randrange(self, start, stop=None, step=1):
            if stop is None:
                if start <= 0:
                    raise ValueError("empty range for randrange()")
                return self._randbelow(start)
            width = stop - start
            if step == 1:
                if width <= 0:
                    raise ValueError("empty range for randrange()")
                return start + self._randbelow(width)
            if step > 0:
                n = (width + step - 1) // step
            elif step < 0:
                n = (width + step + 1) // step
            else:
                raise ValueError("zero step for randrange()")
            if n <= 0:
                raise ValueError("empty range for randrange()")
            return start + step * self._randbelow(n)

        def randint(self, a, b):
            return self.randrange(a, b + 1)

        def _randbelow(self, n):
            if n <= 0:
                raise ValueError("n must be positive")
            k = n.bit_length()
            r = self.getrandbits(k)
            while r >= n:
                r = self.getrandbits(k)
            return r

        def choice(self, seq):
            if not seq:
                raise IndexError("Cannot choose from an empty sequence")
            return seq[self._randbelow(len(seq))]

        def choices(self, population, weights=None, *, cum_weights=None, k=1):
            n = len(population)
            if n == 0:
                raise IndexError("Cannot choose from an empty sequence")
            if cum_weights is None:
                if weights is None:
                    return [population[self._randbelow(n)] for _ in range(k)]
                cum_weights = []
                acc = 0.0
                for w in weights:
                    acc += float(w)
                    cum_weights.append(acc)
            total = cum_weights[-1]
            if total <= 0:
                raise ValueError("Total of weights must be greater than zero")
            out = []
            for _ in range(k):
                x = self.random() * total
                lo, hi = 0, n - 1
                while lo < hi:
                    mid = (lo + hi) // 2
                    if x < cum_weights[mid]:
                        hi = mid
                    else:
                        lo = mid + 1
                out.append(population[lo])
            return out

        def shuffle(self, x):
            for i in range(len(x) - 1, 0, -1):
                j = self._randbelow(i + 1)
                x[i], x[j] = x[j], x[i]

        def sample(self, population, k):
            pool = list(population)
            n = len(pool)
            if not 0 <= k <= n:
                raise ValueError("Sample larger than population or is negative")
            res = []
            for i in range(k):
                j = self._randbelow(n - i)
                res.append(pool[j])
                pool[j] = pool[n - i - 1]
            return res

        def gauss(self, mu=0.0, sigma=1.0):
            z = self._gauss_next
            self._gauss_next = None
            if z is None:
                x2pi = self.random() * 2.0 * _math.pi
                g2rad = _math.sqrt(-2.0 * _math.log(1.0 - self.random()))
                z = _math.cos(x2pi) * g2rad
                self._gauss_next = _math.sin(x2pi) * g2rad
            return mu + z * sigma

        def normalvariate(self, mu=0.0, sigma=1.0):
            return self.gauss(mu, sigma)

        def expovariate(self, lambd=1.0):
            return -_math.log(1.0 - self.random()) / lambd

        def betavariate(self, alpha, beta):
            u = self.random()
            return u ** (1.0 / max(alpha, 1e-6)) / (u ** (1.0 / max(alpha, 1e-6)) + (1.0 - u) ** (1.0 / max(beta, 1e-6)))

    _inst = Random(seed_int)
    _rand_mod.Random = Random
    _rand_mod.SystemRandom = Random
    for _fn in (
        "seed", "random", "uniform", "triangular", "randrange", "randint",
        "choice", "choices", "shuffle", "sample", "gauss", "normalvariate",
        "expovariate", "betavariate", "getrandbits", "randbytes",
    ):
        setattr(_rand_mod, _fn, getattr(_inst, _fn))
    _sys.modules["random"] = _rand_mod

    # 2. uuid（RFC 4122 完整兼容 UUID / uuid4 / uuid3 / uuid5）
    _uuid_mod = _types.ModuleType("uuid")
    _uuid_rng = Random(seed_int ^ 0xA5A5A5A55A5A5A5A)

    class UUID:
        def __init__(self, hex=None, bytes=None, int=None, version=None):
            if bytes is not None:
                if len(bytes) != 16:
                    raise ValueError("bytes is not a 16-char string")
                val = int_from_bytes(bytes)
            elif int is not None:
                val = int
            elif hex is not None:
                h = hex.replace("urn:", "").replace("uuid:", "").strip("{}").replace("-", "")
                if len(h) != 32:
                    raise ValueError("badly formed hexadecimal UUID string")
                val = builtins_int(h, 16)
            else:
                raise TypeError("one of hex, bytes, or int must be given")
            if version is not None:
                val &= ~(0xC000 << 48)
                val |= 0x8000 << 48
                val &= ~(0xF000 << 64)
                val |= version << 76
            self.int = val

        @property
        def hex(self):
            return "%032x" % self.int

        @property
        def bytes(self):
            return self.int.to_bytes(16, "big")

        def __str__(self):
            h = self.hex
            return f"{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}"

        def __repr__(self):
            return f"UUID('{self}')"

        def __eq__(self, other):
            return isinstance(other, UUID) and self.int == other.int

        def __hash__(self):
            return hash(self.int)

    builtins_int = int
    def int_from_bytes(b):
        return builtins_int.from_bytes(b, "big")

    def uuid4():
        return UUID(int=_uuid_rng.getrandbits(128), version=4)

    def uuid3(namespace, name):
        h = _hashlib.md5(namespace.bytes + str(name).encode("utf-8")).digest()
        return UUID(bytes=h[:16], version=3)

    def uuid5(namespace, name):
        h = _hashlib.sha1(namespace.bytes + str(name).encode("utf-8")).digest()
        return UUID(bytes=h[:16], version=5)

    _uuid_mod.UUID = UUID
    _uuid_mod.uuid4 = uuid4
    _uuid_mod.uuid3 = uuid3
    _uuid_mod.uuid5 = uuid5
    _uuid_mod.NAMESPACE_DNS = UUID("6ba7b810-9dad-11d1-80b4-00c04fd430c8")
    _uuid_mod.NAMESPACE_URL = UUID("6ba7b811-9dad-11d1-80b4-00c04fd430c8")
    _uuid_mod.NAMESPACE_OID = UUID("6ba7b812-9dad-11d1-80b4-00c04fd430c8")
    _uuid_mod.NAMESPACE_X500 = UUID("6ba7b814-9dad-11d1-80b4-00c04fd430c8")
    _sys.modules["uuid"] = _uuid_mod

    # 3. secrets（安全口令与无偏随机采样）
    _sec_mod = _types.ModuleType("secrets")
    _sec_rng = Random(seed_int ^ 0x5A5A5A5AA5A5A5A5)
    _sec_mod.choice = _sec_rng.choice
    _sec_mod.randbelow = _sec_rng._randbelow
    _sec_mod.randbits = _sec_rng.getrandbits
    _sec_mod.token_bytes = lambda nbytes=32: _sec_rng.randbytes(32 if nbytes is None else nbytes)
    _sec_mod.token_hex = lambda nbytes=32: _sec_mod.token_bytes(nbytes).hex()
    _sec_mod.token_urlsafe = lambda nbytes=32: _base64.urlsafe_b64encode(_sec_mod.token_bytes(nbytes)).rstrip(b"=").decode("ascii")
    _sec_mod.compare_digest = _hmac.compare_digest
    _sys.modules["secrets"] = _sec_mod
    return {"random": _rand_mod, "uuid": _uuid_mod, "secrets": _sec_mod}
"#;

fn execute_inside_rustpython(
    user_script: &str,
    input_json: &str,
    started: Instant,
) -> Result<PythonSandboxOutput> {
    let interp = InterpreterBuilder::new().init_stdlib().build();
    let entropy_seed = {
        let u = uuid::Uuid::new_v4().as_u128();
        ((u >> 64) as u64) ^ (u as u64)
    };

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
        scope
            .globals
            .set_item("__aurry_entropy_seed__", vm.ctx.new_int(entropy_seed).into(), vm)
            .map_err(|e| format_py_err(vm, e))?;

        let harness_py = format!(
            "{}\n{}",
            SANDBOX_SAFE_STDLIB_SHIMS_PY,
            r#"
import io
import json

_ALLOWED_MODULES = {
    "re", "json", "csv", "math", "cmath", "decimal", "datetime", "time", "calendar",
    "collections", "itertools", "functools", "operator", "string", "textwrap",
    "unicodedata", "statistics", "fractions", "bisect", "heapq", "copy", "io",
    "typing", "enum", "dataclasses", "numbers", "difflib", "hashlib", "hmac", "base64",
    "urllib", "urllib.parse",
    "random", "uuid", "secrets", "struct", "array", "binascii", "zlib",
    "pprint", "shlex", "fnmatch", "abc", "contextlib", "types", "weakref", "copyreg",
    "html", "html.parser", "xml", "xml.etree", "xml.etree.ElementTree",
    "email", "email.utils", "ipaddress", "colorsys", "graphlib", "keyword",
}

_PRELOADED_SAFE = _install_safe_entropy_modules(__aurry_entropy_seed__)
for _mod_name in (
    "statistics", "datetime", "decimal", "hashlib", "hmac", "base64", "zlib",
    "ipaddress", "collections", "itertools", "functools", "re", "csv", "math",
    "cmath", "struct", "array", "binascii", "string", "textwrap", "unicodedata",
    "difflib", "pprint", "shlex", "fnmatch", "html", "colorsys", "graphlib",
):
    try:
        _PRELOADED_SAFE[_mod_name] = __import__(_mod_name, None, None, (), 0)
    except Exception:
        pass

_orig_import = __builtins__["__import__"] if isinstance(__builtins__, dict) else __builtins__.__import__

def _safe_import(name, globals=None, locals=None, fromlist=(), level=0):
    root = name.split(".")[0]
    if name not in _ALLOWED_MODULES and root not in _ALLOWED_MODULES:
        raise ImportError(f"安全沙箱已禁止导入外部/系统模块: {name}")
    if name in _PRELOADED_SAFE and not fromlist and level == 0:
        return _PRELOADED_SAFE[name]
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
"#
        );

        let code_obj = vm
            .compile(
                &harness_py,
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
        let escape_res = run_cleaning_script("import os\nresult_rows = []", headers.clone(), rows.clone(), 5);
        assert!(escape_res.is_err(), "沙箱必须阻断 import os");

        // 数据生成与统计常用安全模块（random / uuid / secrets / statistics / zlib）应 100% 可用
        let gen_script = r#"
import random
from random import choice
import uuid
from uuid import uuid4
import secrets
import statistics
import zlib

random.seed(42)
depts = ["财政科", "民生科", "数据中心"]
vals = [random.randint(100, 999) for _ in range(5)]
mean_v = round(statistics.mean(vals), 2)
token = secrets.token_hex(4)
compressed = zlib.compress(b"aurry-test")
assert len(compressed) > 0
uid = str(uuid4())
assert len(uid) == 36
result_rows = [
    {"uid": uid, "dept": choice(depts), "mean": mean_v, "tok": token}
]
"#;
        let gen_res = run_cleaning_script(gen_script, headers, rows, 10)?;
        assert_eq!(gen_res.rows.len(), 1);
        assert_eq!(gen_res.headers, vec!["uid", "dept", "mean", "tok"]);
        Ok(())
    }
}
