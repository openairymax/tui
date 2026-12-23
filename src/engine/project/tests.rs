// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::{Phase, Projection};
use crate::engine::event::model::{Body, Cognition, Control, Domain, Event, Outcome};
use serde_json::json;

fn ev(seq: u64, body: Body) -> Event {
    Event { seq, ts: 0, body }
}

fn start(seq: u64) -> Event {
    ev(
        seq,
        Body::Control(Control::State {
            id: "t1".into(),
            name: "running".into(),
        }),
    )
}

fn state(seq: u64, id: &str, name: &str) -> Event {
    ev(
        seq,
        Body::Control(Control::State {
            id: id.into(),
            name: name.into(),
        }),
    )
}

fn end(seq: u64) -> Event {
    ev(
        seq,
        Body::Outcome(Outcome::End {
            status: "completed".into(),
            data: "{\"status\":\"completed\"}".into(),
        }),
    )
}

/// 骨架可调用：折叠后水位、计数与相位如实反映事件流。
#[test]
fn folds_stream_into_state() {
    let mut p = Projection::new();
    assert_eq!((p.applied(), p.seq(), p.phase()), (0, 0, Phase::Idle));

    p.apply(&start(1));
    p.apply(&ev(
        2,
        Body::Cognition(Cognition::Delta { text: "答".into() }),
    ));
    assert_eq!(p.phase(), Phase::Running);
    assert_eq!(p.count(Domain::Control), 1);
    assert_eq!(p.count(Domain::Cognition), 1);

    p.apply(&end(3));
    assert_eq!(p.phase(), Phase::Closed);
    assert_eq!(p.seq(), 3);
    assert_eq!(p.applied(), 3);
}

/// 终态载荷随收口落地，并在下一次开跑时清空（不跨轮串用）。
#[test]
fn terminal_payload_follows_run_boundary() {
    let mut p = Projection::new();
    assert_eq!(p.terminal(), None);
    p.apply(&start(1));
    p.apply(&end(2));
    assert_eq!(p.terminal(), Some("{\"status\":\"completed\"}"));
    p.apply(&start(3));
    assert_eq!(p.terminal(), None);
}

/// 门禁、失败与开跑配置各就各位，并在下一轮开跑时一起清空。
#[test]
fn gate_fault_cfg_follow_run_boundary() {
    let mut p = Projection::new();
    p.apply(&start(1));
    p.apply(&ev(
        2,
        Body::Control(Control::Cfg {
            key: "mode".into(),
            value: json!("task"),
        }),
    ));
    p.apply(&ev(
        3,
        Body::Control(Control::Gate {
            name: "needs_criteria".into(),
            payload: json!({"goal": "g"}),
        }),
    ));
    assert_eq!(p.cfg("mode").and_then(|v| v.as_str()), Some("task"));
    let gate = p.gate().expect("门禁");
    assert_eq!(
        (gate.name.as_str(), &gate.payload),
        ("needs_criteria", &json!({"goal": "g"}))
    );

    p.apply(&ev(
        4,
        Body::Outcome(Outcome::Err {
            reason: "upstream".into(),
            text: "上游不可达".into(),
            next: "retry".into(),
        }),
    ));
    let fault = p.fault().expect("失败");
    assert_eq!(
        (
            fault.reason.as_str(),
            fault.text.as_str(),
            fault.next.as_str()
        ),
        ("upstream", "上游不可达", "retry")
    );

    p.apply(&start(5));
    assert!(p.gate().is_none(), "新一轮不留旧门禁");
    assert!(p.fault().is_none(), "新一轮不留旧失败");
    assert!(p.cfg("mode").is_none(), "新一轮不留旧配置");
}

/// 收口是稳定终态：收口后的杂项事件不把它改回运行中。
#[test]
fn close_is_sticky_until_next_run() {
    let mut p = Projection::default();
    p.apply(&start(1));
    p.apply(&end(2));
    p.apply(&ev(
        3,
        Body::Control(Control::State {
            id: "t1".into(),
            name: "unknown".into(),
        }),
    ));
    assert_eq!(p.phase(), Phase::Closed);
}

/// 帧号水位只增不减：乱序到达的旧帧不把水位拉回去。
#[test]
fn watermark_is_monotonic() {
    let mut p = Projection::new();
    p.apply(&start(7));
    p.apply(&start(3));
    assert_eq!(p.seq(), 7);
}

fn delta(seq: u64, text: &str) -> Event {
    ev(seq, Body::Cognition(Cognition::Delta { text: text.into() }))
}

/// 增量路径：新事件只追加自己的行，旧行逐字段不变（旧帧不重算）。
#[test]
fn appends_without_rewriting_history() {
    let mut p = Projection::new();
    for i in 1..=3u64 {
        p.apply(&delta(i, "片段"));
    }
    let frozen = p.msgs().rows().to_vec();
    assert_eq!(frozen.len(), 3);

    p.apply(&delta(4, "新片"));
    assert_eq!(&p.msgs().rows()[..3], frozen.as_slice());
    assert_eq!(p.msgs().len(), 4);
    assert_eq!(p.msgs().last().map(|m| m.seq), Some(4));
}

/// 非认知事件不占消息表：计数增加而表长度不变。
#[test]
fn control_events_leave_table_alone() {
    let mut p = Projection::new();
    p.apply(&start(1));
    p.apply(&end(2));
    assert!(p.msgs().is_empty());
    assert_eq!(p.count(Domain::Control), 1);
    assert_eq!(p.count(Domain::Outcome), 1);
}

/// 脏区可枚举：只标记入表行，取走后清空，相邻区间合并为一段。
#[test]
fn dirty_ranges_follow_message_rows() {
    let mut p = Projection::new();
    p.apply(&delta(1, "一"));
    p.apply(&delta(2, "二"));
    p.apply(&start(3));
    assert_eq!(p.dirty().count(), 2);
    assert_eq!(p.dirty().segs(), 1);
    assert!(p.dirty().covers(1));
    assert!(!p.dirty().covers(2), "控制帧没有消息行");

    p.apply(&delta(4, "四"));
    let spans: Vec<(usize, usize)> = p.drain_dirty().iter().map(|s| (s.from, s.to)).collect();
    assert_eq!(spans, vec![(0, 3)], "控制帧不占行，三段自动并成一段");
    assert!(p.dirty().is_empty(), "取走后清空");
}

/// 任务表随事件流推进：同一身份只有一行，消息表不受影响。
#[test]
fn tasks_track_state_transitions() {
    let mut p = Projection::new();
    p.apply(&start(1));
    p.apply(&state(2, "t1", "executing"));
    p.apply(&delta(3, "答"));

    assert_eq!(p.tasks().len(), 1);
    let row = p.tasks().get("t1").expect("任务行");
    assert_eq!((row.state.as_str(), row.rev), ("executing", 2));
    assert_eq!(p.msgs().len(), 1, "状态帧不进消息表");

    p.apply(&state(4, "t2", "submitted"));
    assert_eq!(p.tasks().len(), 2);
}

/// 工具表随执行面事件推进：调用与结果合成一行，消息表不受影响。
#[test]
fn tools_track_calls() {
    use crate::engine::event::model::Execution;
    use crate::engine::project::tools::Status;

    let mut p = Projection::new();
    p.apply(&ev(1, Body::Execution(Execution::Tools { count: 4 })));
    p.apply(&ev(
        2,
        Body::Execution(Execution::Call {
            id: "c1".into(),
            name: "shell".into(),
            args: serde_json::json!("ls"),
        }),
    ));
    p.apply(&ev(
        3,
        Body::Execution(Execution::Result {
            id: "c1".into(),
            ok: true,
            text: "done".into(),
        }),
    ));

    assert_eq!(p.tools().catalog(), Some(4));
    assert_eq!(p.tools().len(), 1);
    assert_eq!(p.tools().rows()[0].status, Status::Ok);
    assert!(p.msgs().is_empty(), "执行帧不进消息表");
    assert_eq!(p.count(Domain::Execution), 3);
}

/// 审批表随控制面事件推进：请求与裁决合成一行，超时由后续帧收口。
#[test]
fn approvals_follow_control_frames() {
    use crate::engine::project::approvals::Verdict;

    let ask = |seq: u64, ts: u64, wait: u64| Event {
        seq,
        ts,
        body: Body::Control(Control::Ask {
            id: "a1".into(),
            tool: "shell".into(),
            target: "rm -rf build".into(),
            timeout_ms: wait,
        }),
    };

    let mut p = Projection::new();
    p.apply(&ask(1, 1_000, 200));
    assert_eq!(p.approvals().pending().count(), 1);
    assert!(p.msgs().is_empty());

    p.apply(&ev(
        2,
        Body::Control(Control::Answer {
            id: "a1".into(),
            ok: true,
        }),
    ));
    assert_eq!(
        p.approvals().get("a1").map(|r| r.verdict),
        Some(Verdict::Approved)
    );

    p.apply(&ask(3, 2_000, 50));
    assert_eq!(
        p.approvals().get("a1").map(|r| r.verdict),
        Some(Verdict::Approved)
    );
    assert_eq!(p.approvals().len(), 1, "同号请求不重复建行");
}
