// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::super::*;

impl App {
    /// 切换任务流阶段并记录日志。
    ///
    /// 阶段迁移是排查任务流问题的关键节点：Chat → GCCP → GRAD → Executing，
    /// 每次迁移都留下 info 级埋点（含来源/目标阶段与中文名），便于事后回溯。
    pub(in crate::app) fn set_flow_phase(&mut self, to: FlowPhase) {
        let from = self.flow_phase;
        if from != to {
            log::info!("flow_phase: {:?} -> {:?}（{}）", from, to, to.label());
            self.flow_phase = to;
        }
    }

    /// 切换任务控制状态并记录日志。
    ///
    /// 人工中止（Ctrl+X）与自然完成/复位都会经过此处，状态迁移是任务
    /// 控制问题排查的关键节点；暂停不经此处，只由 `task_state` 事件驱动。
    pub(in crate::app) fn set_task_control(&mut self, to: TaskControl) {
        let from = self.task_control;
        if from != to {
            log::info!("task_control: {:?} -> {:?}（{}）", from, to, to.label());
            self.task_control = to;
        }
    }

    /// 任务集状态迁移（C-14-07）唯一入口：记录迁移轨迹，供事故复盘对账。
    /// D-13：唯一事实源在服务端（协议 task_state 事件与 agent.turns 台账），
    /// 本地不再落第二事实源文件。
    pub(in crate::app) fn set_task_state(&mut self, to: TaskState) {
        let from = self.task_state;
        if from != to {
            log::info!("task_state: {:?} -> {:?}（{}）", from, to, to.label());
            self.task_state = to;
        }
    }

    /// C-15：task_state 事件 → 任务集状态（D-13 事实源取代 run_end 推断）。
    /// needs_intent 门禁帧已由客户端转译为 RunResponse.needs_intent，不经
    /// 本路径；未知状态忽略（宽容读取）。
    pub(in crate::app) fn observe_task_state(&mut self, state: &str) {
        let Some(to) = gccp::task_state_of(state) else {
            return;
        };
        self.set_task_state(to);
    }

    /// C-17：判据复核结果上屏（唯一呈现出口）。通过时给条数，未通过时给
    /// 逐项 type/expect/实际值；无 verification 字段时静默（旧引擎/无判据）。
    pub(in crate::app) fn show_verify(&mut self, r: &RunResponse) {
        let v = match r.verification.as_ref() {
            Some(v) => v,
            None => return,
        };
        let n = v
            .get("items")
            .and_then(|i| i.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            self.add_message(MessageRole::System, format!("完成判据复核通过（{n} 项）"));
        } else {
            self.add_message(
                MessageRole::System,
                format!("完成判据未通过：{}", verify_brief(Some(v))),
            );
        }
    }

    /// 消费协议终态（C-14-07）：`paused` 进入可续跑暂停并保存令牌；
    /// 其余终态把旧暂停复位为执行中。返回 true 表示已按暂停路径处理，
    /// 调用方不得再把引擎的预算提示当普通回复落盘。
    ///
    /// 事实源只认 `run_end.status`（D-13 落地后为 `task_state` 事件），
    /// 正文标记不参与本状态迁移。
    pub(in crate::app) fn observe_run_end(&mut self, r: &RunResponse) -> bool {
        // D-13：task_state 事件是唯一事实源。若已收终态与 run_end.status
        // 冲突（例如事件已 failed、结果帧却说 completed），以 task_state
        // 为准并告警——两条通道各自改写界面会让用户看到互相矛盾的结论。
        if let Some(s) = r.status.as_deref() {
            if let Some(ev) = gccp::task_state_of(s) {
                if self.task_state.is_terminal() && self.task_state != ev {
                    log::warn!(
                        "终态冲突：已收 task_state={:?}，run_end.status={}（以 task_state 为准）",
                        self.task_state,
                        s
                    );
                    let body = gccp::strip_task_done(&r.response);
                    if !body.trim().is_empty() {
                        self.add_message(MessageRole::Agent, body);
                    }
                    return true;
                }
            }
        }
        // C-17：判据无法取证 → 未验证态（内容可交付，但明确不是已完成）。
        if r.status.as_deref() == Some("unverified") {
            self.resume_token = None;
            self.set_task_state(TaskState::Unverified);
            self.add_message(
                MessageRole::System,
                format!(
                    "任务未验证：{}输入「继续」补充判据后复跑，或输入「放弃」结束任务。",
                    verify_brief(r.verification.as_ref())
                ),
            );
            let body = gccp::strip_task_done(&r.response);
            if !body.trim().is_empty() {
                self.add_message(MessageRole::Agent, body);
            }
            return true;
        }
        if r.status.as_deref() != Some("paused") {
            if self.task_state == TaskState::Paused {
                self.set_task_state(TaskState::Executing);
                self.resume_token = None;
            }
            return false;
        }
        self.resume_token = r.resume_token.clone();
        let token_hint = if self.resume_token.is_some() {
            "已保存续跑令牌。"
        } else {
            "未收到续跑令牌。"
        };
        self.set_task_state(TaskState::Paused);
        self.add_message(
            MessageRole::System,
            format!(
                "任务已暂停：{}。{}输入{}。",
                stop_brief(r),
                token_hint,
                TaskState::choices()
            ),
        );
        true
    }

    /// 非预算类中断 → 失败态（C-14-07）：禁止静默停留执行中。
    pub(in crate::app) fn enter_task_failure(&mut self, reason: &str) {
        self.resume_token = None;
        self.set_task_state(TaskState::Failed);
        self.add_message(
            MessageRole::System,
            format!("任务执行失败：{}。输入{}。", reason, TaskState::choices()),
        );
    }

    /// D-12：消费 agent.turns 查询结果——取最近一条 paused 回合的令牌续跑。
    pub(in crate::app) fn apply_turn_state(&mut self, res: Result<serde_json::Value>) {
        let value = match res {
            Ok(v) => v,
            Err(e) => {
                self.add_message(
                    MessageRole::System,
                    format!("取回断点令牌失败（服务可能仍在重启）：{}", e),
                );
                return;
            }
        };
        match paused_token(&value) {
            Some(t) if !t.is_empty() => {
                self.resume_token = Some(t);
                self.resume_blocked_task();
            }
            _ => {
                self.add_message(
                    MessageRole::System,
                    "服务端没有可续跑的暂停回合（回合可能已结束或未留下令牌）；请重新下发任务。"
                        .to_string(),
                );
            }
        }
    }

    /// 阻断态三选（继续/放弃/查看失败步骤）。返回是否已消费本次输入。
    pub(in crate::app) fn handle_blocked_choice(&mut self, input: &str) -> bool {
        match input {
            "继续" | "continue" => {
                self.resume_blocked_task();
                true
            }
            "放弃" | "abandon" => {
                self.abandon_blocked_task();
                true
            }
            "查看失败步骤" | "失败步骤" => {
                self.show_failed_steps();
                true
            }
            _ => false,
        }
    }

    /// 「继续」：有令牌则原地续跑（复用 resume_token，不重放历史）；
    /// 无令牌如实告知不可续跑，不发起整轮重放。
    fn resume_blocked_task(&mut self) {
        let Some(token) = self.resume_token.take() else {
            // D-12：重启后本地令牌随进程消失，但服务端仍保存着断点。
            if self.task_state == TaskState::Paused {
                self.add_message(
                    MessageRole::System,
                    "本地没有续跑令牌，正在从服务端取回断点…".to_string(),
                );
                self.start_turns_pending();
                return;
            }
            self.add_message(
                MessageRole::System,
                "本次中断没有续跑令牌，无法原地续跑；请输入修改意见或重新下发任务。".to_string(),
            );
            return;
        };
        self.set_task_state(TaskState::Executing);
        self.add_message(
            MessageRole::System,
            "从断点继续（复用 resume_token，不重放整轮历史）…".to_string(),
        );
        self.start_stream_pending(
            PendingKind::StreamRound {
                input: "继续".to_string(),
            },
            None,
            Some(token),
        );
    }

    /// 「放弃」：结束本次任务集并回到普通对话（不再保留断点）。
    fn abandon_blocked_task(&mut self) {
        self.resume_token = None;
        self.set_task_state(TaskState::Executing);
        if self.task_mode {
            self.exit_task_mode();
        } else {
            self.set_flow_phase(FlowPhase::Chat);
            self.add_message(
                MessageRole::System,
                "已放弃本次任务，回到普通对话。".to_string(),
            );
        }
    }

    /// 「查看失败步骤」：列出最近轨迹中的失败调用与换路原因（只读协议字段）。
    fn show_failed_steps(&mut self) {
        let lines: Vec<String> = self
            .last_tool_trace
            .iter()
            .filter(|t| t.ok == Some(0))
            .map(|t| {
                let brief: String = t
                    .result
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect();
                match t.switch_reason.as_deref() {
                    Some(why) => format!("- {}：{}（换路原因：{}）", t.tool, brief, why),
                    None => format!("- {}：{}", t.tool, brief),
                }
            })
            .collect();
        let text = if lines.is_empty() {
            "最近一轮没有失败的工具调用；失败发生在模型思考或传输层。".to_string()
        } else {
            format!("最近的失败步骤：\n{}", lines.join("\n"))
        };
        self.add_message(MessageRole::System, text);
    }
}

/// D-12：从 agent.turns 应答中取最近一条 paused 回合的续跑令牌。
///
/// 纯函数（不读 App 状态），便于直测；令牌缺失或为空都按「不可续跑」处理，
/// 由调用方给出重新下发的提示。
pub(in crate::app) fn paused_token(value: &serde_json::Value) -> Option<String> {
    value
        .get("turns")?
        .as_array()?
        .iter()
        .find(|t| t.get("state").and_then(|s| s.as_str()) == Some("paused"))?
        .get("token")?
        .as_str()
        .map(str::to_string)
}

/// N-7：暂停原因的原话。事实源是 run_end.stop_reason（与 rounds_used /
/// rounds_limit 同源）；旧引擎不带该键时按轮次预算兜底，措辞与 0.1.20 一致。
fn stop_brief(r: &RunResponse) -> String {
    use agentrt_rs::run_stream::gen as g;
    let used = match (r.rounds_used, r.rounds_limit) {
        (Some(u), Some(l)) if l > 0 => format!("工具轮次 {u}/{l}"),
        (Some(u), _) => format!("已用工具轮次 {u}"),
        _ => String::new(),
    };
    let head = match r.stop_reason.as_deref() {
        Some(g::AIRY_RS_STOP_ROUNDS) => "工具轮次到达显式上限",
        Some(g::AIRY_RS_REASON_BUDGET) => "token 预算已用尽",
        Some(g::AIRY_RS_STOP_CANCELLED) => "本轮已被取消",
        _ => "工具轮次预算耗尽",
    };
    if used.is_empty() {
        head.to_string()
    } else {
        format!("{head}（{used}）")
    }
}

/// C-17：未验证终态的判据摘要（最多 3 条，超出的以「等 N 项」收口）。
/// 判据证据来自 tool_d verifier，字段 type/expect/actual 由协议固定。
fn verify_brief(v: Option<&serde_json::Value>) -> String {
    let items = v
        .and_then(|v| v.get("items"))
        .and_then(|i| i.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let mut lines: Vec<String> = Vec::new();
    let mut total = 0usize;
    for it in items {
        if it.get("pass").and_then(|p| p.as_bool()) != Some(false) {
            continue;
        }
        total += 1;
        if lines.len() >= 3 {
            continue;
        }
        let ty = it.get("type").and_then(|x| x.as_str()).unwrap_or("?");
        let expect = it.get("expect").and_then(|x| x.as_str()).unwrap_or("");
        let actual = it.get("actual").and_then(|x| x.as_str()).unwrap_or("");
        lines.push(format!("{ty} {expect}（实际 {actual}）"));
    }
    if lines.is_empty() {
        return "未提供可复核的完成判据。".to_string();
    }
    let mut out = lines.join("；");
    if total > lines.len() {
        out.push_str(&format!("等 {} 项", total));
    }
    format!("未达成判据：{out}。")
}

#[cfg(test)]
mod tests {
    use super::{paused_token, stop_brief, verify_brief};
    use crate::client::RunResponse;
    use agentrt_rs::run_stream::gen;
    use serde_json::json;

    /// N-7：暂停说明以 stop_reason 为准，轮次只作用量后缀；旧引擎缺键时
    /// 仍按 0.1.20 的轮次预算措辞兜底。
    #[test]
    fn stop_brief_follows_reason() {
        let mut r = RunResponse {
            rounds_used: Some(8),
            rounds_limit: Some(8),
            ..Default::default()
        };
        assert_eq!(stop_brief(&r), "工具轮次预算耗尽（工具轮次 8/8）");

        r.stop_reason = Some(gen::AIRY_RS_STOP_ROUNDS.to_string());
        assert_eq!(stop_brief(&r), "工具轮次到达显式上限（工具轮次 8/8）");

        r.stop_reason = Some(gen::AIRY_RS_REASON_BUDGET.to_string());
        assert_eq!(stop_brief(&r), "token 预算已用尽（工具轮次 8/8）");

        r.rounds_limit = Some(0);
        r.stop_reason = Some(gen::AIRY_RS_STOP_CANCELLED.to_string());
        assert_eq!(stop_brief(&r), "本轮已被取消（已用工具轮次 8）");
    }

    #[test]
    fn paused_token_picks_first_paused_turn() {
        let v = json!({"count": 3, "turns": [
            {"turn_id": "a", "state": "running", "token": "run"},
            {"turn_id": "b", "state": "paused", "token": "tok-1"},
            {"turn_id": "c", "state": "paused", "token": "tok-2"},
        ]});
        assert_eq!(paused_token(&v).as_deref(), Some("tok-1"));
    }

    #[test]
    fn paused_token_ignores_missing_or_empty() {
        assert_eq!(paused_token(&json!({"turns": []})), None);
        assert_eq!(
            paused_token(&json!({"turns": [{"state": "running", "token": "x"}]})),
            None
        );
        assert_eq!(paused_token(&json!({"turns": [{"state": "paused"}]})), None);
        assert_eq!(paused_token(&json!({})), None);
    }

    #[test]
    fn verify_brief_lists_unmet_items() {
        let v = json!({"ok": false, "items": [
            {"type": "file", "expect": "out/r.txt contains done", "actual": "absent", "pass": false},
            {"type": "cmd", "expect": "test -f out/r.txt", "actual": "exit=1", "pass": false},
            {"type": "service", "expect": "tcp:8080", "actual": "open", "pass": true},
        ]});
        let s = verify_brief(Some(&v));
        assert!(s.contains("file out/r.txt contains done（实际 absent）"));
        assert!(s.contains("cmd test -f out/r.txt（实际 exit=1）"));
        assert!(!s.contains("service"));
    }

    #[test]
    fn verify_brief_without_evidence_is_explicit() {
        assert_eq!(verify_brief(None), "未提供可复核的完成判据。");
        assert_eq!(
            verify_brief(Some(&json!({"ok": true, "items": []}))),
            "未提供可复核的完成判据。"
        );
    }
}
