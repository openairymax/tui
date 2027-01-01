// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::EventClient;
use crate::engine::event::pipe::Spec;
use crate::engine::project::Phase;
use std::time::{Duration, Instant};

/// 子进程角色标记：只有带此变量的子测试进程才执行帧逻辑。
const CHILD_ENV: &str = "AIRY_EV_CLIENT_CHILD";

/// 子进程用例全名（宿主以 `--exact` 只跑它）。
const CHILD: &str = "client::event::tests::child";

/// 起一个本测试进程的副本，按角色驱动管道。
fn spec(mode: &str) -> Spec {
    let exe = std::env::current_exe().expect("测试二进制路径");
    Spec::new(
        &exe.to_string_lossy(),
        &[
            "--exact",
            CHILD,
            "--nocapture",
            "--quiet",
            "--test-threads=1",
        ],
    )
    .env(CHILD_ENV, mode)
}

/// 轮询直到条件成立；超时即失败（用例的唯一时间上界）。
fn until(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("等待超时：{what}");
}

/// 事件流端到端：hello 被接收 → prompt 开跑 → run_end 收口 → 快照与
/// 水位到位 → 停止后子进程正常退出。
#[test]
fn folds_frames_into_snapshot() {
    let c = EventClient::start(&spec("session")).expect("事件客户端可起");
    assert!(c.pid() > 0, "子进程标识可读");
    until("心跳入表", || c.stats().applied >= 1);
    c.prompt("你好", None).expect("prompt 帧可写");
    until("运行收口", || c.stats().ended);

    let st = c.stats();
    assert_eq!(st.applied, 3, "心跳 + 开跑 + 收口各折一条");
    assert_eq!(st.watermark, 3, "水位按帧号推进");
    // 子进程是本测试二进制的 libtest 宿主，用例开跑前的横幅行必然先于首帧
    // 抵达，按语法过滤掉它们正是 Frames 的约定；此处只断言语义层零丢弃。
    assert_eq!((st.rejects, st.gaps, st.unknown), (0, 0, 0));
    let snap = c.snapshot();
    assert_eq!(snap.phase(), Phase::Closed);
    assert_eq!(snap.tasks().len(), 1, "任务身份随 run_start 入表");

    let status = c.stop(Duration::from_secs(5)).expect("停止可完成");
    assert!(status.success(), "读到 EOF 的子进程应正常退出");
    assert!(!c.alive(), "停止后不再存活");
}

/// 三类丢弃各自计数：坏行、版本不符、未识别类型；序号跳号只报一次。
#[test]
fn counts_dropped_frames_by_cause() {
    let c = EventClient::start(&spec("messy")).expect("事件客户端可起");
    until("流结束", || c.stats().ended);

    let st = c.stats();
    assert_eq!(st.applied, 1, "只有心跳能折出事件");
    assert_eq!(st.rejects, 1, "schema 不匹配的帧被拒收");
    assert_eq!(st.unknown, 1, "未识别类型只计数不产出");
    assert_eq!(st.gaps, 1, "seq 1→3 只报一次断点");
    assert_eq!(st.repeats, 0);
    assert!(st.bad >= 1, "非 JSON 行计入坏帧");
    assert_eq!(st.watermark, 3, "被拒收的帧不推进水位");

    c.stop(Duration::from_secs(5)).expect("停止可完成");
}

/// 续收握手：hello 带上次水位，断言器从下一帧续接。
#[test]
fn resume_carries_last_consumed_seq() {
    let c = EventClient::resume(&spec("hello7"), 7).expect("事件客户端可起");
    assert_eq!(c.stats().watermark, 7, "水位继承自握手");
    let status = c.stop(Duration::from_secs(5)).expect("停止可完成");
    assert!(status.success(), "子进程须收到 last_seq=7 后正常退出");
}

/// 停止后五类输入帧一律失败：不重试、不降级，错误种类可判定。
///
/// 五帧同测而不是只测 prompt：写路径共用 `write`，但帧构造函数各不相同，
/// 任一构造错误都必须在同一处暴露，不能等接线时才在运行期发现。
#[test]
fn writes_fail_after_stop() {
    let c = EventClient::start(&spec("hang")).expect("事件客户端可起");
    c.stop(Duration::from_millis(50)).expect("停止可完成");
    let errs = [
        c.prompt("x", None).expect_err("prompt 写端已关"),
        c.paste("y").expect_err("paste 写端已关"),
        c.cancel().expect_err("cancel 写端已关"),
        c.confirm("c1", true).expect_err("confirm 写端已关"),
        c.query("q1", "hall.board", &serde_json::json!({}))
            .expect_err("query 写端已关"),
    ];
    for err in errs {
        assert_eq!(err.kind(), std::io::ErrorKind::NotConnected);
    }
}

/// 查询应答：按 id 暂存、摘取即删，且不进入投影事件流。
#[test]
fn answers_query_by_id() {
    let c = EventClient::start(&spec("query")).expect("事件客户端可起");
    until("心跳入表", || c.stats().applied >= 1);
    c.query("q7", "hall.board", &serde_json::json!({"limit": 2}))
        .expect("query 帧可写");
    until("应答入表", || c.stats().watermark >= 2);

    let v = c.take_query("q7").expect("应答按 id 可摘");
    assert_eq!(v["ok"], serde_json::json!(true));
    assert_eq!(v["result"]["agents"][0]["id"], serde_json::json!("a1"));
    assert!(c.take_query("q7").is_none(), "摘取即删");
    let st = c.stats();
    assert_eq!((st.applied, st.unknown), (1, 0), "应答不产事件、不计未知");

    let status = c.stop(Duration::from_secs(5)).expect("停止可完成");
    assert!(status.success(), "查询应答后子进程正常退出");
}

/// 克隆共享同一条流：投影与存活判定对两个句柄一致。
#[test]
fn clones_share_one_stream() {
    let c = EventClient::start(&spec("session")).expect("事件客户端可起");
    let c2 = c.clone();
    until("心跳入表", || c2.stats().applied >= 1);
    assert_eq!(c.snapshot(), c2.snapshot());
    c.stop(Duration::from_millis(50)).expect("停止可完成");
    assert!(!c2.alive(), "停进程对所有句柄生效");
}

/// 子进程侧：按角色读写管道，写完即退出（不经过 libtest 汇总）。
/// 未带角色标记时直接返回——宿主套件里的同名用例是空操作。
#[test]
fn child() {
    match std::env::var(CHILD_ENV).as_deref() {
        Ok("session") => child_session(),
        Ok("messy") => child_messy(),
        Ok("hello7") => child_hello(7),
        Ok("query") => child_query(),
        Ok("stderr") => child_stderr(),
        Ok("snapshot") => child_snapshot(),
        Ok("hang") => std::thread::sleep(Duration::from_secs(30)),
        _ => {}
    }
}

/// 快照角色：先发一条消息，再用带 typed recent 的快照刷新状态。
fn child_snapshot() {
    if !line().contains("\"hello\"") {
        std::process::exit(2);
    }
    emit(
        r#"{"schema":1,"seq":1,"ts":1,"type":"message","payload":{"data":{"role":"assistant","content":"before"}}}"#,
    );
    emit(
        r#"{"schema":1,"seq":2,"ts":2,"type":"snapshot","payload":{"state":"running","last_seq":2,"recent":[{"seq":1,"type":"message","payload":{"data":{"role":"assistant","content":"before"}}},{"seq":2,"type":"message","payload":{"data":{"role":"assistant","content":"recent"}}}]}}"#,
    );
    emit(r#"{"schema":1,"seq":2,"ts":2,"type":"heartbeat","payload":{}}"#);
    std::thread::sleep(Duration::from_millis(150));
    std::process::exit(0);
}

/// 诊断角色：握手后向 stderr 写一条错误，再发心跳并短暂停留。
fn child_stderr() {
    if !line().contains("\"hello\"") {
        std::process::exit(2);
    }
    eprintln!("ERROR: stderr probe");
    emit(r#"{"schema":1,"seq":1,"ts":1,"type":"heartbeat","payload":{}}"#);
    std::thread::sleep(Duration::from_millis(100));
    std::process::exit(0);
}

/// 会话角色：读 hello → 回心跳；读 prompt → 回开跑与收口。
fn child_session() {
    if !line().contains("\"hello\"") {
        std::process::exit(2);
    }
    emit(r#"{"schema":1,"seq":1,"ts":1,"type":"heartbeat","payload":{}}"#);
    if !line().contains("\"prompt\"") {
        std::process::exit(2);
    }
    emit(r#"{"schema":1,"seq":2,"ts":2,"type":"run_start","payload":{"task_id":"t1"}}"#);
    emit(r#"{"schema":1,"seq":3,"ts":3,"type":"run_end","payload":{"data":{"status":"completed","reason":"done","usage":{}}}}"#);
    std::process::exit(0);
}

/// CLI 的 stderr 诊断行被捕获并按级别入队，错误行标记为 ERROR。
#[test]
fn captures_cli_stderr_as_error() {
    let c = EventClient::start(&spec("stderr")).expect("事件客户端可起");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = None;
    while Instant::now() < deadline {
        let lines = c.drain_stderr();
        if let Some(line) = lines.into_iter().next() {
            found = Some(line);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let line = found.expect("应捕获 CLI stderr 诊断行");
    assert_eq!(line.level, "ERROR");
    assert!(line.text.contains("stderr probe"));
    let _ = c.stop(Duration::from_secs(5));
}

/// 快照帧按 recent 回放补历史，且快照状态不清理已入表的消息。
#[test]
fn snapshot_replays_recent_and_keeps_history() {
    let c = EventClient::start(&spec("snapshot")).expect("事件客户端可起");
    until("快照与 recent 回放完成", || c.stats().watermark >= 2);
    let snap = c.snapshot();
    assert_eq!(snap.msgs().len(), 2, "既有消息保留，recent 追加一条");
    assert_eq!(snap.phase(), Phase::Running);
    let _ = c.stop(Duration::from_secs(5));
}

/// 脏流角色：坏行、旧版本帧、跳号与未识别类型各一。
fn child_messy() {
    emit("not a frame");
    emit(r#"{"schema":2,"seq":1,"ts":0,"type":"heartbeat","payload":{}}"#);
    emit(r#"{"schema":1,"seq":1,"ts":0,"type":"heartbeat","payload":{}}"#);
    emit(r#"{"schema":1,"seq":3,"ts":0,"type":"mystery","payload":{}}"#);
    std::process::exit(0);
}

/// 查询角色：读 hello → 回心跳；读 query 帧 → 按 id 回 query_result。
fn child_query() {
    if !line().contains("\"hello\"") {
        std::process::exit(2);
    }
    emit(r#"{"schema":1,"seq":1,"ts":1,"type":"heartbeat","payload":{}}"#);
    let q = line();
    if !q.contains("\"query\"")
        || !q.contains("\"hall.board\"")
        || !q.contains("\"q7\"")
        || !q.contains("\"limit\"")
    {
        std::process::exit(2);
    }
    emit(
        r#"{"schema":1,"seq":2,"ts":2,"type":"query_result","payload":{"id":"q7","ok":true,"result":{"agents":[{"id":"a1"}]}}}"#,
    );
    std::process::exit(0);
}

/// 握手校验角色：last_seq 不对即以 2 退出。
fn child_hello(want: u64) {
    let hello = line();
    let ok = hello.contains(&format!("\"last_seq\":{want}"));
    std::process::exit(if ok { 0 } else { 2 });
}

/// 读一行 stdin；EOF 返回空串，调用方据此判失败。
fn line() -> String {
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).expect("子进程读 stdin");
    s
}

/// 写一行帧并立即刷出：父进程按行消费，不依赖退出时的缓冲区。
fn emit(text: &str) {
    use std::io::Write;
    println!("{text}");
    std::io::stdout().flush().expect("子进程刷 stdout");
}
