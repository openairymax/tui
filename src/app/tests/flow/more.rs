// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::*;
use crate::memory::MirrorMemory;
use std::time::Duration;

/// 缺口④（0.1.20）：Plugins 面板整表滚动——翻页偏移只增不减到负、封顶不回绕。
#[test]
fn plugins_scroll_clamps() {
    let _h = crate::test_env::Home::new("plugins-scroll");
    let mut app = App::new("agents/main.agent.yaml");
    app.plugins_pgup();
    assert_eq!(app.plugins_scroll, 0, "顶部 PgUp 不得回绕");
    app.plugins_pgdn();
    assert!(app.plugins_scroll > 0, "PgDn 应下翻");
    app.plugins_pgup();
    assert_eq!(app.plugins_scroll, 0, "翻回顶部归零");
}

/// 缺口③（0.1.20）：工具结果正文必须入对话历史——此前成功结果整体丢弃、
/// 失败只留 120 字符首行，用户回看对话无法知道工具实际返回了什么。
#[test]
fn tool_result_body_lands_in_history() {
    let _h = crate::test_env::Home::new("hist-trace");
    let mut app = App::new("agents/main.agent.yaml");
    app.memory = Box::new(MirrorMemory::volatile());

    let trace = crate::client::ToolTrace {
        tool: "fs_read".to_string(),
        arguments: "{}".to_string(),
        result: "第一行正文\n第二行正文".to_string(),
        ok: Some(1),
        switch_reason: None,
    };
    let run = RunResponse {
        session_id: "s".to_string(),
        response: "done".to_string(),
        tokens_used: None,
        cost_usd: None,
        thinking: None,
        tool_trace: Some(vec![trace]),
        gccp_need_interaction: false,
        gccp_questions: Vec::new(),
        status: None,
        resume_token: None,
        rounds_used: None,
        rounds_limit: None,
        ..Default::default()
    };
    app.apply_chat_result("读文件".to_string(), Ok(run));
    let hit = app
        .messages
        .iter()
        .find(|m| m.role == MessageRole::ToolResult)
        .expect("成功结果应入史");
    assert!(
        hit.content.contains("第二行正文"),
        "正文须完整入史（非仅首行）: c={}",
        hit.content
    );
}

// ─────────── U15（0.1.19 L7）：实时统计节流（§6.7 #5）───────────

/// §6.7 #5：busy 耗时统计按 DEFAULT_LIVE_PUBLISH_INTERVAL_MS 节拍发布——
/// 节拍内多帧推进（16ms 帧节拍）快照冻结不随帧重算，跨节拍才取真实
/// 耗时；busy 重启即归零，不残留上一轮耗时（状态行不逐 delta 刷屏）。
#[test]
fn busy_secs_snapshot_publishes_on_interval() {
    let _h = crate::test_env::Home::new("busy-secs-throttle");
    let mut app = App::new("agents/main.agent.yaml");

    app.begin_busy();
    assert_eq!(app.busy_shown_secs, 0.0, "busy 启动即归零");

    // 首帧（<250ms）：保持受理初值，不逐帧重算
    app.set_clock(0);
    assert_eq!(app.busy_shown_secs, 0.0);
    // 同一节拍内连续多帧：快照冻结，不随帧跳变
    app.set_clock(16);
    app.set_clock(200);
    app.set_clock(249);
    assert_eq!(app.busy_shown_secs, 0.0, "节拍内快照不得跳变");
    // 跨节拍：发布真实耗时（时钟单调，快照必已离开零值）
    app.set_clock(250);
    assert!(app.busy_shown_secs > 0.0, "跨节拍须刷新: {}", app.busy_shown_secs);
    // 新节拍内再推进：继续冻结
    let shown = app.busy_shown_secs;
    app.set_clock(400);
    assert_eq!(app.busy_shown_secs, shown, "新节拍内不得刷新");
    // 再跨节拍：继续按节拍发布
    app.set_clock(500);
    assert!(app.busy_shown_secs > shown, "再跨节拍须继续刷新");
    // busy 重启：归零，上一轮耗时不得残留
    app.begin_busy();
    assert_eq!(app.busy_shown_secs, 0.0);
}

// ─────────── C-14-07：任务集 Failed/Paused 状态机与三选 ───────────

fn paused_run() -> RunResponse {
    RunResponse {
        session_id: "s".to_string(),
        response: String::new(),
        tokens_used: Some(3),
        cost_usd: None,
        thinking: None,
        tool_trace: None,
        gccp_need_interaction: false,
        gccp_questions: Vec::new(),
        status: Some("paused".to_string()),
        resume_token: Some("tok-1".to_string()),
        rounds_used: Some(8),
        rounds_limit: Some(8),
        ..Default::default()
    }
}

/// 预算暂停：状态迁移只认 run_end.status，保存令牌并给出三选，且不把
/// 引擎预算提示当任务回复入史。
#[test]
fn paused_run_enters_three_choice_state() {
    use crate::gccp::{FlowPhase, TaskState};
    let _h = crate::test_env::Home::new("c14-paused");
    let mut app = App::new("agents/main.agent.yaml");
    app.memory = Box::new(MirrorMemory::volatile());
    app.task_mode = true;
    app.set_flow_phase(FlowPhase::Executing);

    app.apply_chat_result("执行任务".to_string(), Ok(paused_run()));

    assert_eq!(app.task_state, TaskState::Paused, "预算耗尽须进入暂停态");
    assert_eq!(app.resume_token.as_deref(), Some("tok-1"), "续跑令牌须保存");
    let note = app.messages.back().expect("暂停说明已入史").content.clone();
    assert!(note.contains("工具轮次 8/8"), "须说明预算用量: {note}");
    for key in ["继续", "放弃", "查看失败步骤"] {
        assert!(note.contains(key), "三选缺少 {key}: {note}");
    }
    assert!(
        !app.messages
            .iter()
            .any(|m| m.role == MessageRole::Agent && m.content.contains("budget")),
        "预算提示不得作为回复入史"
    );
}

/// C-15 / IS-12：暂停只由 task_state 事件推进，本地不持有暂停态。
#[test]
fn pause_state_follows_task_events() {
    use crate::gccp::{FlowPhase, TaskState};
    let _h = crate::test_env::Home::new("c15-pause-events");
    let mut app = App::new("agents/main.agent.yaml");
    app.task_mode = true;
    app.set_flow_phase(FlowPhase::Executing);

    app.observe_task_state("paused");
    assert_eq!(app.task_state, TaskState::Paused);
    app.observe_task_state("executing");
    assert_eq!(app.task_state, TaskState::Executing);
    app.observe_task_state("unknown-state");
    assert_eq!(
        app.task_state,
        TaskState::Executing,
        "未知状态不得改写任务态"
    );
}

/// 非预算中断：任务上下文中的错误落到 Failed，禁止静默停留在执行中。
#[test]
fn failed_run_enters_failed_state() {
    use crate::gccp::TaskState;
    let _h = crate::test_env::Home::new("c14-failed");
    let mut app = App::new("agents/main.agent.yaml");
    app.memory = Box::new(MirrorMemory::volatile());
    app.task_mode = true;

    app.apply_chat_result(
        "执行任务".to_string(),
        Err(anyhow::anyhow!("tool service unreachable")),
    );

    assert_eq!(app.task_state, TaskState::Failed);
    let note = app.messages.back().expect("失败说明已入史").content.clone();
    assert!(note.contains("查看失败步骤"), "须给出失败出口: {note}");
}

/// D-12：暂停态无本地令牌时「继续」改从服务端取回断点，不整轮重放。
/// 重启后本地令牌随进程消失，但 agent_d 仍保存着 paused 回合。
#[tokio::test]
async fn resume_without_token_queries_server_turns() {
    use crate::gccp::TaskState;
    let _h = crate::test_env::Home::new("c14-no-token");
    let mut app = App::new("agents/main.agent.yaml");
    app.task_state = TaskState::Paused;
    app.resume_token = None;
    attach_pipe(&mut app);

    app.submit_input("继续").expect("continue");
    assert!(app.is_busy(), "应发起 agent.turns 断点查询");
    let note = app.messages.back().expect("说明已入史").content.clone();
    assert!(
        note.contains("从服务端取回断点"),
        "须说明正在取回断点: {note}"
    );
    app.abort_task();
}

/// D-12：agent.turns 返回 paused 回合时，取令牌原地续跑。
#[tokio::test]
async fn apply_turn_state_resumes_with_server_token() {
    use crate::gccp::TaskState;
    let _h = crate::test_env::Home::new("c14-turns");
    let mut app = App::new("agents/main.agent.yaml");
    app.task_state = TaskState::Paused;
    app.resume_token = None;
    attach_pipe(&mut app);

    let turns = serde_json::json!({"count": 2, "turns": [
        {"turn_id": "a", "state": "running", "token": "skip"},
        {"turn_id": "b", "state": "paused", "token": "tok-9"},
    ]});
    app.apply_turn_state(Ok(turns));
    assert!(app.is_busy(), "取得令牌后应发起续跑");
    assert_eq!(app.task_state, TaskState::Executing);
    app.abort_task();
}

/// 有令牌时「继续」以 resume_token 续跑，且不把「继续」当用户消息入史。
#[tokio::test]
async fn resume_with_token_dispatches_resume() {
    use crate::gccp::TaskState;
    let _h = crate::test_env::Home::new("c14-resume");
    let mut app = App::new("agents/main.agent.yaml");
    app.task_state = TaskState::Paused;
    app.resume_token = Some("tok-2".to_string());
    attach_pipe(&mut app);

    app.submit_input("继续").expect("continue");
    assert!(app.is_busy(), "有令牌应发起续跑请求");
    assert!(
        !app.messages
            .iter()
            .any(|m| m.role == MessageRole::User && m.content == "继续"),
        "三选输入不应作为用户消息入史"
    );
    app.abort_task();
}

/// 查看失败步骤：只读轨迹字段，列出失败调用与换路原因。
#[test]
fn view_failed_steps_lists_switch_reason() {
    use crate::gccp::TaskState;
    let _h = crate::test_env::Home::new("c14-steps");
    let mut app = App::new("agents/main.agent.yaml");
    app.task_state = TaskState::Failed;
    app.last_tool_trace = vec![crate::client::ToolTrace {
        tool: "shell_run".to_string(),
        arguments: "{}".to_string(),
        result: "Error: command not found".to_string(),
        ok: Some(0),
        switch_reason: Some("identical call blocked after 2 failures".to_string()),
    }];

    app.submit_input("查看失败步骤").expect("steps");
    let note = app.messages.back().expect("步骤说明已入史").content.clone();
    assert!(note.contains("shell_run"), "须列出失败工具: {note}");
    assert!(
        note.contains("identical call blocked"),
        "须列出换路原因: {note}"
    );
    assert!(!app.is_busy(), "查看失败步骤不应发起请求");
}

/// 纯文本辅助轮判定：仅 GCCP 提问/GRAD 生成/修订走 llm.complete，
/// 对话轮与已确认的执行轮必须留在任务编排通道。
#[test]
fn text_round_classification() {
    assert!(super::super::dispatch::is_text_round(
        &PendingKind::AskGccp { round: 1 }
    ));
    assert!(super::super::dispatch::is_text_round(
        &PendingKind::GradPlan
    ));
    assert!(super::super::dispatch::is_text_round(
        &PendingKind::GradConfirm { confirmed: false }
    ));
    assert!(!super::super::dispatch::is_text_round(
        &PendingKind::GradConfirm { confirmed: true }
    ));
    assert!(!super::super::dispatch::is_text_round(
        &PendingKind::ChatRound {
            input: String::new()
        }
    ));
    assert!(!super::super::dispatch::is_text_round(
        &PendingKind::StreamRound {
            input: String::new()
        }
    ));
}

/// 纯文本辅助轮经查询帧 llm.complete 下发：不建运行轮 lane，在途句柄
/// 携带查询 id，中止时清空。
#[tokio::test]
async fn text_round_uses_query_frame() {
    let _h = crate::test_env::Home::new("text-round-query");
    let mut app = App::new("agents/main.agent.yaml");
    attach_pipe(&mut app);
    app.start_text_pending(PendingKind::GradPlan, "生成流程图");
    let p = app.pending.as_ref().expect("应登记在途请求");
    let qid = p.query_id.as_deref().expect("文本轮须带查询 id");
    assert!(qid.starts_with("text."), "查询 id 应独立编号: {qid}");
    assert!(app.lane.is_none(), "文本轮不应创建运行轮 lane");
    app.abort_task();
    assert!(app.pending.is_none(), "中止后应清空在途请求");
}

/// llm.complete 应答映射：文本/令牌/费用来自 provider，不伪造任务字段。
#[test]
fn complete_reply_maps_provider_fields() {
    let v = serde_json::json!({
        "choices": [{ "content": "[CRITERIA][][/CRITERIA]" }],
        "usage": { "total_tokens": 42 },
        "cost_usd": 0.01
    });
    let r = super::super::query::complete_reply(&v).expect("应能解析");
    assert_eq!(r.response, "[CRITERIA][][/CRITERIA]");
    assert_eq!(r.tokens_used, Some(42));
    assert_eq!(r.cost_usd, Some(0.01));
    let u = r.usage.expect("应带 usage");
    assert_eq!(u.total, 42);
    assert_eq!(u.source, "provider");
    assert!(r.task_id.is_none(), "文本轮不得伪造任务身份");

    let empty =
        super::super::query::complete_reply(&serde_json::json!({})).expect("空应答也可解析");
    assert!(empty.response.is_empty());
    assert!(empty.tokens_used.is_none());
    assert!(empty.cost_usd.is_none());
}
