// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 事件客户端（0.1.21 X1-25a，§23.1.5）：TUI 侧唯一的事件/投影数据入口。
//
// 本模块不向 daemon 发任何 RPC：它起一个 `airy_cli --events ndjson` 子进程
// （D-15 出口），把 stdout 的 NDJSON 帧按既有链路折进投影，渲染侧只读快照。
//
//   管道 → Frames（语法过滤，X1-04）
//        → Envelope（契约校验，X1-05）
//        → Tracker（序号断言，X1-08）
//        → map::events（语义归域，X1-06/07）
//        → Projection（唯一折叠点，X1-10）
//
// 读线程是 std 管道的唯一消费者：stdout 交出后只有它推进投影，渲染侧只能
// 克隆快照，无法回写。写方向只有五类输入帧（prompt/paste/cancel/confirm/
// query），与 CLI 的 cli_ev_in.c 一一对应；帧格式由本模块集中构造，调用方
// 不拼 JSON。观察面读统一走 query：CLI 取值后回 query_result，按 id 暂存，
// 面板以 take_query 摘取后自行判读 ok/error，不进入投影事件语义。
//
// 停止语义与 `pipe::Feed` 一致：关 stdin → 宽限 → 强杀 → 回收，随后等读线程
// 看到 EOF。`Clone` 只复制句柄（Arc），最后一个句柄丢弃才停子进程；后台任务
// 可以安全持有一份而不延长会话寿命。
//
// 运行轮与审批已全部收敛到本模块（`app::lane` 唯一入口）。观察面读也已
// 全部迁到 query 帧——tool.list、agent.turns、telemetry、llm.get_stats、
// mem.*、hall.*、运维命令、健康探测与槽位快照均经事件管道取值，网关读侧
// RPC 清零，网关直连客户端已删除（X1-29a）。
//
// 门禁口径按客户端入口计（当前共 0 处），基线见
// scripts/gate/rpc-sites.baseline，上限为 0（X1-29a）。

#![cfg_attr(not(test), allow(dead_code))]

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader};
use std::process::{ChildStderr, ChildStdout, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{json, Value};

use crate::engine::event::envelope::Envelope;
use crate::engine::event::frame::Frames;
use crate::engine::event::gap::{self, Gaps};
use crate::engine::event::map;
use crate::engine::event::model::{Body, Control, Event};
use crate::engine::event::pipe::{Feed, Spec, STOP_GRACE};
use crate::engine::event::seq::Watch;
use crate::engine::logfile::LineLog;
use crate::engine::project::{Gate, Projection};

/// 折叠游标与丢弃计数：读线程写，渲染侧读。
///
/// `watermark` 取自序号断言器而非投影：一帧可能不产出事件（未识别类型），
/// 但它仍然占号；续收握手必须用「已消费到第几帧」而不是「折了几条事件」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stats {
    pub(crate) applied: u64,
    pub(crate) watermark: u64,
    pub(crate) bad: u64,
    pub(crate) rejects: u64,
    pub(crate) gaps: u64,
    pub(crate) repeats: u64,
    pub(crate) unknown: u64,
    pub(crate) ended: bool,
}

/// 事件客户端：起事件源、写输入帧、把事件流折成投影快照。
#[derive(Clone)]
pub(crate) struct EventClient {
    inner: Arc<Inner>,
}

struct Inner {
    feed: Mutex<Feed>,
    state: Arc<Mutex<State>>,
    reader: Mutex<Option<JoinHandle<()>>>,
}

/// 一条 CLI stderr 诊断：级别由文本前缀/关键词判定，供日志面板分级展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StderrLine {
    pub(crate) level: &'static str,
    pub(crate) text: String,
}

/// 折叠状态：投影、序号断言器、断点台账、查询应答、诊断与丢弃计数。
struct State {
    proj: Projection,
    watch: Watch,
    gaps: Gaps,
    gap_audit: Option<LineLog>,
    queries: HashMap<String, Value>,
    stderr: VecDeque<StderrLine>,
    replay_upto: u64,
    last_seq: u64,
    last_ts: u64,
    bad: u64,
    rejects: u64,
    unknown: u64,
    ended: bool,
}

impl EventClient {
    /// 从流首起（D-15 的 seq 自 1 开始）。
    pub(crate) fn start(spec: &Spec) -> io::Result<Self> {
        Self::open(spec, 0)
    }

    /// 断线续收：hello 带上已消费的水位，序号断言从下一帧续接。
    pub(crate) fn resume(spec: &Spec, last_seq: u64) -> io::Result<Self> {
        Self::open(spec, last_seq)
    }

    /// 起子进程 → 发 hello → 交出 stdout → 起读线程。
    ///
    /// hello 先于读线程发出：CLI 可能立刻回帧，先交出 stdout 再握手会让首帧
    /// 堆积在管道里（无害但延迟），而先握手后起线程不会丢帧——管道有缓冲。
    fn open(spec: &Spec, last_seq: u64) -> io::Result<Self> {
        let mut feed = Feed::spawn(spec)?;
        let hello = json!({"type": "hello", "last_seq": last_seq});
        feed.send(&hello.to_string())?;
        let out = feed
            .take_out()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "事件源 stdout 读端缺失"))?;
        let err = feed.take_err();

        let state = Arc::new(Mutex::new(State {
            proj: Projection::new(),
            watch: Watch::resume(last_seq),
            gaps: Gaps::new(),
            gap_audit: gap::open_audit(),
            queries: HashMap::new(),
            stderr: VecDeque::new(),
            replay_upto: 0,
            last_seq,
            last_ts: 0,
            bad: 0,
            rejects: 0,
            unknown: 0,
            ended: false,
        }));
        if let Some(err) = err {
            let err_state = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("airy-stderr".into())
                .spawn(move || read_err(err, err_state));
        }
        let reader = std::thread::Builder::new()
            .name("airy-events".into())
            .spawn({
                let state = Arc::clone(&state);
                move || pump(out, state)
            })?;

        Ok(Self {
            inner: Arc::new(Inner {
                feed: Mutex::new(feed),
                state,
                reader: Mutex::new(Some(reader)),
            }),
        })
    }

    /// 下发一轮输入。CLI 侧以 `kind` 分派，帧格式只在本模块构造。
    ///
    /// `opts` 是该轮运行侧选项（history / model / gccp_answers / resume_token
    /// 等），CLI 将其并入 task.submit_stream 的 params；goal/mode/client 仍由
    /// CLI 权威赋值。None 表示纯文本轮。
    pub(crate) fn prompt(&self, text: &str, opts: Option<&Value>) -> io::Result<()> {
        let mut frame = json!({"type": "input", "kind": "prompt", "text": text});
        if let Some(o) = opts {
            frame["opts"] = o.clone();
        }
        self.write(&frame)
    }

    /// 粘贴输入：与 prompt 同语义，只为保留终端侧的粘贴来源。
    pub(crate) fn paste(&self, text: &str) -> io::Result<()> {
        self.write(&json!({"type": "input", "kind": "paste", "text": text}))
    }

    /// 中止当前运行；无运行中任务时由 CLI 裁决，客户端不做本地判断。
    pub(crate) fn cancel(&self) -> io::Result<()> {
        self.write(&json!({"type": "input", "kind": "cancel"}))
    }

    /// 回应审批请求：request_id 必须来自 `control_request` 帧。
    pub(crate) fn confirm(&self, request_id: &str, allow: bool) -> io::Result<()> {
        let behavior = if allow { "allow" } else { "deny" };
        self.write(&json!({
            "type": "input",
            "kind": "confirm",
            "request_id": request_id,
            "behavior": behavior,
        }))
    }

    /// 观察面读：只读面板数据，不走运行事件语义。
    ///
    /// `id` 由调用方生成并在应答里回显，用于把异步返回配回发起查询的面板；
    /// 结果由 `take_query` 摘取，未摘取的应答留在表里（按 id 覆盖）。
    pub(crate) fn query(&self, id: &str, method: &str, params: &Value) -> io::Result<()> {
        self.write(&json!({
            "type": "input",
            "kind": "query",
            "id": id,
            "method": method,
            "params": params,
        }))
    }

    /// 摘取一条查询应答（`{"id","ok","result"|"error"}`），取走即删。
    pub(crate) fn take_query(&self, id: &str) -> Option<Value> {
        lock(&self.inner.state).queries.remove(id)
    }

    /// 取走自上次调用以来捕获的 CLI stderr 诊断行（分级结果）。
    pub(crate) fn drain_stderr(&self) -> Vec<StderrLine> {
        let mut s = lock(&self.inner.state);
        s.stderr.drain(..).collect()
    }

    /// 回应审批并把本地裁决折进投影：同一请求只可能有一个结论。
    ///
    /// 帧直达 CLI 后，投影表不会自己变——线上没有「裁决已收到」的回帧，
    /// 行会悬读到超时。这里按事件流最后时刻补一条本地 `Control::Answer`，
    /// 让界面与用户动作同拍收口；不推进 Watch，续传水位仍只由线上帧推进。
    pub(crate) fn answer(&self, request_id: &str, allow: bool) -> io::Result<()> {
        self.confirm(request_id, allow)?;
        let mut s = lock(&self.inner.state);
        let ev = Event {
            seq: s.last_seq,
            ts: s.last_ts,
            body: Body::Control(Control::Answer {
                id: request_id.to_owned(),
                ok: allow,
            }),
        };
        s.proj.apply(&ev);
        Ok(())
    }

    fn write(&self, frame: &Value) -> io::Result<()> {
        let mut feed = lock(&self.inner.feed);
        feed.send(&frame.to_string())
    }

    /// 当前投影快照：克隆后与后续帧无关，渲染侧可放心跨帧持有。
    pub(crate) fn snapshot(&self) -> Projection {
        lock(&self.inner.state).proj.clone()
    }

    /// 摘取本轮门禁：结算时消费一次，避免同一门禁跨轮重复呈递。
    pub(crate) fn take_gate(&self) -> Option<Gate> {
        lock(&self.inner.state).proj.take_gate()
    }

    /// 折叠游标与丢弃计数（状态栏与诊断直接读）。
    pub(crate) fn stats(&self) -> Stats {
        let s = lock(&self.inner.state);
        Stats {
            applied: s.proj.applied(),
            watermark: s.watch.next().saturating_sub(1),
            bad: s.bad,
            rejects: s.rejects,
            gaps: s.watch.gaps(),
            repeats: s.watch.repeats(),
            unknown: s.unknown,
            ended: s.ended,
        }
    }

    /// 子进程是否仍存活：不等待、不回收，只做非阻塞判定。
    pub(crate) fn alive(&self) -> bool {
        let mut feed = lock(&self.inner.feed);
        matches!(feed.alive(), Ok(None))
    }

    /// 子进程终态：已退出并收割后返回 `Some`；`try_wait` 本身完成回收，
    /// 因此空闲期轮询 `alive()` 顺带消灭僵尸（0.1.21）。
    pub(crate) fn status(&self) -> Option<ExitStatus> {
        let mut feed = lock(&self.inner.feed);
        feed.alive().ok().flatten()
    }

    /// 子进程标识（日志与诊断用）。
    pub(crate) fn pid(&self) -> u32 {
        lock(&self.inner.feed).pid()
    }

    /// 停止并回收：子进程先退，读线程随后看到 EOF。
    ///
    /// 先停子进程再 join：反过来会在子进程仍写 stdout 时等一个不会到来的
    /// EOF。宽限期到点即强杀，join 因此有上界。
    pub(crate) fn stop(&self, grace: Duration) -> io::Result<ExitStatus> {
        let status = {
            let mut feed = lock(&self.inner.feed);
            feed.stop(grace)
        };
        let handle = lock(&self.inner.reader).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        status
    }
}

/// 读线程：逐帧折叠，EOF 或读错误即收尾。
///
/// 单帧的坏不影响整条链路：语法层已滤掉非对象行，契约层拒收版本不匹配的
/// 帧，语义层对未识别类型只计数不产出。读取错误（管道断裂）无法恢复，
/// 记一次告警后退出——重连归 X1-19，不在本模块偷偷重试。
fn pump(out: ChildStdout, state: Arc<Mutex<State>>) {
    let mut frames = Frames::new(BufReader::new(out));
    loop {
        let frame = match frames.next() {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) => {
                log::warn!("事件流读取失败：{e}");
                break;
            }
        };
        let env = match Envelope::read(frame) {
            Ok(env) => env,
            Err(_) => {
                let mut s = lock(&state);
                s.bad = frames.bad();
                s.rejects = s.rejects.saturating_add(1);
                continue;
            }
        };
        let mut s = lock(&state);
        s.bad = frames.bad();
        let snap = env.kind == "snapshot";
        // 快照直写不消费 CLI 事件序号：不推进水位，避免与随后补发帧乱序。
        if !snap {
            if let Some(v) = s.watch.feed(env.seq) {
                s.gaps.note(v, env.ts.saturating_mul(1_000));
            }
            s.last_seq = s.last_seq.max(env.seq);
        }
        s.last_ts = s.last_ts.max(env.ts);
        if env.kind == "query_result" {
            if let Some(id) = env.payload["id"].as_str() {
                s.queries.insert(id.to_owned(), env.payload);
            }
            continue;
        }
        let snap_recent = if snap {
            env.payload.get("recent").cloned()
        } else {
            None
        };
        let snap_cursor = if snap {
            env.payload
                .get("last_seq")
                .and_then(Value::as_u64)
                .unwrap_or(s.last_seq)
        } else {
            0
        };
        let snap_ts = env.ts;
        let events = map::events(env);
        if events.is_empty() && snap_recent.is_none() {
            s.unknown = s.unknown.saturating_add(1);
            continue;
        }
        for ev in &events {
            s.proj.apply(ev);
        }
        if let Some(items) = snap_recent {
            if let Some(arr) = items.as_array() {
                replay_recent(arr, snap_cursor, snap_ts, &mut s);
            }
        }
        if !snap {
            s.replay_upto = s.replay_upto.max(s.last_seq);
        }
    }
    let mut s = lock(&state);
    s.bad = frames.bad();
    // 流结束即把台账落盘：审计通道未开启时 `flush_to` 不执行，内存台账
    // 随 State 一起释放，不留下半截文件。
    let State {
        gaps, gap_audit, ..
    } = &mut *s;
    if let Some(log) = gap_audit.as_mut() {
        gaps.flush_to(log);
    }
    s.ended = true;
}

/// CLI stderr 级别判定：无法解析的普通输出降为 INFO，错误关键词升为 ERROR。
fn level_of(line: &str) -> &'static str {
    let up = line.to_ascii_uppercase();
    if up.contains("ERROR") || up.contains("FATAL") || up.contains("PANIC") || line.contains("失败")
    {
        "ERROR"
    } else if up.contains("WARN") || line.contains("警告") {
        "WARN"
    } else {
        "INFO"
    }
}

/// stderr 读取线程：逐行入有界队列，EOF 或子进程回收时自然退出。
fn read_err(err: ChildStderr, state: Arc<Mutex<State>>) {
    for line in BufReader::new(err).lines().map_while(Result::ok) {
        let text = line.trim_end().to_string();
        if text.is_empty() {
            continue;
        }
        let item = StderrLine {
            level: level_of(&text),
            text,
        };
        let mut s = lock(&state);
        if s.stderr.len() >= 128 {
            s.stderr.pop_front();
        }
        s.stderr.push_back(item);
    }
}

/// 快照 recent 回放：只补 cursor 内尚未落表的事件，避免与实时补发重复。
fn replay_recent(items: &[Value], cursor: u64, ts: u64, s: &mut State) {
    for item in items {
        let Some(seq) = item.get("seq").and_then(Value::as_u64) else {
            continue;
        };
        if seq == 0 || seq <= s.replay_upto || seq > cursor {
            continue;
        }
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        let payload = item.get("payload").unwrap_or(item);
        for body in map::bodies(kind, payload, seq) {
            s.proj.apply(&Event { seq, ts, body });
        }
        s.replay_upto = s.replay_upto.max(seq);
    }
}

/// 取锁并吞掉毒化：锁内只有计数器与纯数据，前一个 panic 不影响后续读取。
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Err(e) = lock(&self.feed).stop(STOP_GRACE) {
            log::warn!("事件源子进程回收失败：{e}");
        }
        let handle = lock(&self.reader).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests;
