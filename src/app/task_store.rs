// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 任务态启动恢复（D-13）：状态唯一事实源在服务端（协议 task_state 事件与
// agent.turns 断点台账）。旧版本地 task_state.json 已删除——那是与账本
// 并行的第二事实源，跨进程重启时可能把早已结束的任务误报为阻断态。
// C-15：重启后除恢复暂停令牌外，还凭 agent.turns 的 turn_id（即 run_id）
// 回放账本事件，把关闭前的时间线（诉求、计划、工具、终态）还原到对话区。

use super::*;

/// C-15：从 agent.turns 应答中选待恢复回合（paused 优先，其次 running）。
/// `turn_id` 即服务端运行标识（任务提交以 task_id 为 run_id），也是账本
/// 落盘键，可直接交给 hall.replay 取时间线事件。
pub(super) fn restore_target(value: &serde_json::Value) -> Option<(String, &'static str)> {
    let turns = value.get("turns")?.as_array()?;
    for state in ["paused", "running"] {
        let found = turns.iter().find_map(|t| {
            if t.get("state").and_then(|s| s.as_str()) != Some(state) {
                return None;
            }
            let id = t.get("turn_id").and_then(|x| x.as_str())?;
            (!id.is_empty()).then(|| id.to_string())
        });
        if let Some(id) = found {
            return Some((id, state));
        }
    }
    None
}

/// 账本事件内容兼容对象与 JSON 字符串两种落盘形态。
fn event_payload(e: &HallEvent) -> Option<serde_json::Value> {
    if e.content.is_object() {
        return Some(e.content.clone());
    }
    e.content
        .as_str()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
}

/// 从计划 JSON 中提取步骤文案；兼容数组根与 `steps`/`nodes` 包装，
/// 每项兼容字符串与常见键（title/step/goal/action）。
fn plan_steps(plan: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(plan) else {
        return Vec::new();
    };
    let arr = v
        .as_array()
        .or_else(|| v.get("steps").and_then(|x| x.as_array()))
        .or_else(|| v.get("nodes").and_then(|x| x.as_array()));
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .map(|s| {
            if let Some(t) = s.as_str() {
                return t.to_string();
            }
            ["title", "step", "goal", "action"]
                .iter()
                .find_map(|k| s.get(*k).and_then(|x| x.as_str()).filter(|t| !t.is_empty()))
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

/// C-15：把 hall.replay 的落盘事件还原为对话时间线消息序列（纯函数）。
/// 仅消费 run_start / plan / tools / run_result；其余事件留给 /chain 面板。
pub(super) fn timeline_messages(events: &[HallEvent]) -> Vec<(MessageRole, String)> {
    let mut out: Vec<(MessageRole, String)> = Vec::new();
    for e in events {
        let Some(c) = event_payload(e) else {
            continue;
        };
        let kind = c
            .get("event")
            .and_then(|x| x.as_str())
            .or_else(|| c.get("type").and_then(|x| x.as_str()))
            .unwrap_or("");
        match kind {
            "run_start" => {
                let prompt = c
                    .get("prompt")
                    .and_then(|x| x.as_str())
                    .filter(|p| !p.is_empty());
                if let Some(p) = prompt {
                    out.push((MessageRole::User, p.to_string()));
                }
            }
            "plan" => {
                let plan = c.get("plan").and_then(|x| x.as_str()).unwrap_or("");
                let steps = plan_steps(plan);
                out.push((
                    MessageRole::ToolCall,
                    format!("已生成 {} 步执行计划", steps.len()),
                ));
                for (i, s) in steps.iter().enumerate() {
                    let text = if s.is_empty() {
                        "（未命名步骤）"
                    } else {
                        s.as_str()
                    };
                    out.push((
                        MessageRole::ToolCall,
                        format!("计划 {}/{}：{}", i + 1, steps.len(), text),
                    ));
                }
            }
            "tools" => {
                if let Some(arr) = c.get("tools").and_then(|x| x.as_array()) {
                    for t in arr {
                        let tool = t.get("tool").and_then(|x| x.as_str()).unwrap_or("?");
                        let args = t.get("args").and_then(|x| x.as_str()).unwrap_or("");
                        let res = t.get("result").and_then(|x| x.as_str()).unwrap_or("");
                        out.push((
                            MessageRole::ToolCall,
                            super::toolcat::event_line(tool, args, true),
                        ));
                        if !res.trim().is_empty() {
                            let brief: String =
                                res.replace(['\n', '\r'], " ").chars().take(160).collect();
                            out.push((MessageRole::ToolResult, format!("{tool} 返回：{brief}")));
                        }
                    }
                }
            }
            "run_result" => {
                let text = c
                    .get("text")
                    .and_then(|x| x.as_str())
                    .filter(|t| !t.trim().is_empty());
                if let Some(text) = text {
                    out.push((MessageRole::Agent, text.to_string()));
                }
                let state = c
                    .get("state")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty());
                if let Some(state) = state {
                    out.push((MessageRole::System, format!("任务终态：{state}")));
                }
            }
            _ => {}
        }
    }
    out
}

impl App {
    /// 启动期恢复探测（D-13）：与首帧并发，异步查询服务端未完成回合，
    /// 不占 busy、不阻塞首绘。
    pub fn probe_restore_task_state(&mut self) {
        if self.restore_q {
            return;
        }
        match self.send_query("restore.turns", "agent.turns", &serde_json::json!({})) {
            Ok(()) => self.restore_q = true,
            Err(e) => log::debug!("启动恢复查询下发失败（服务端未起时静默）: {e}"),
        }
    }

    /// 消费启动恢复结果：仅当本会话尚未进入阻断态时采用服务端 paused 回合，
    /// 恢复暂停态并给出三选提示；C-15 起同时凭 run_id 回放时间线；失败或
    /// 无未完成回合静默（daemon 未起属正常路径）。
    pub fn poll_restore_task_state(&mut self) {
        if self.restore_q {
            match self.take_query("restore.turns") {
                Some(Ok(v)) => {
                    self.restore_q = false;
                    self.apply_restore_state(&v);
                }
                Some(Err(e)) => {
                    self.restore_q = false;
                    log::debug!("启动恢复查询失败（服务端未起时静默）: {e}");
                }
                None if !self.pipe_alive() => self.restore_q = false,
                None => {}
            }
        }
        self.poll_restore_timeline();
    }

    fn apply_restore_state(&mut self, v: &serde_json::Value) {
        if self.task_state != TaskState::Executing {
            return;
        }
        let Some((run_id, state)) = restore_target(v) else {
            return;
        };
        if state == "paused" {
            if let Some(token) = super::task::paused_token(v).filter(|t| !t.is_empty()) {
                self.resume_token = Some(token);
                self.task_state = TaskState::Paused;
                log::info!("启动恢复：服务端存在 paused 回合");
                self.add_message(
                    MessageRole::System,
                    format!(
                        "上次退出时有未完成任务（{}）：输入{}。",
                        TaskState::Paused.label(),
                        TaskState::choices()
                    ),
                );
            }
        } else {
            self.task_mode = true;
            self.add_message(
                MessageRole::System,
                format!("检测到运行中的任务（run_id={run_id}），正在恢复时间线…"),
            );
        }
        self.start_restore_timeline(&run_id);
    }

    /// C-15：异步回放账本事件（hall.replay），结果由 poll_restore_timeline 消费。
    fn start_restore_timeline(&mut self, run_id: &str) {
        if self.restore_timeline_q {
            return;
        }
        match self.send_query(
            "restore.replay",
            "hall.replay",
            &serde_json::json!({ "task_id": run_id }),
        ) {
            Ok(()) => {
                self.restore_timeline_q = true;
                self.restore_run_id = Some(run_id.to_string());
            }
            Err(e) => log::debug!("启动时间线恢复下发失败: {e}"),
        }
    }

    fn poll_restore_timeline(&mut self) {
        if !self.restore_timeline_q {
            return;
        }
        match self.take_query("restore.replay") {
            Some(Ok(v)) => {
                self.restore_timeline_q = false;
                let run_id = self.restore_run_id.take().unwrap_or_default();
                let events: Vec<HallEvent> = v
                    .get("events")
                    .and_then(|e| serde_json::from_value(e.clone()).ok())
                    .unwrap_or_default();
                self.apply_restored_timeline(&run_id, &events);
            }
            Some(Err(e)) => {
                self.restore_timeline_q = false;
                self.restore_run_id = None;
                log::debug!("启动时间线恢复失败: {e}");
            }
            None if !self.pipe_alive() => {
                self.restore_timeline_q = false;
                self.restore_run_id = None;
            }
            None => {}
        }
    }

    fn apply_restored_timeline(&mut self, run_id: &str, events: &[HallEvent]) {
        let msgs = timeline_messages(events);
        if msgs.is_empty() {
            self.add_message(
                MessageRole::System,
                format!("run_id={run_id} 暂无可恢复的时间线事件"),
            );
            return;
        }
        for (role, text) in msgs {
            self.add_message(role, text);
        }
        self.add_message(
            MessageRole::System,
            format!("已按 run_id={run_id} 恢复时间线（{} 条事件）", events.len()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn evt(category: &str, content: serde_json::Value) -> HallEvent {
        HallEvent {
            file_id: "f".to_string(),
            category: category.to_string(),
            task_id: "run-1".to_string(),
            tenant_id: String::new(),
            node_id: String::new(),
            ts_utc: String::new(),
            seq: 0,
            gseq: 0,
            content,
        }
    }

    #[test]
    fn restore_target_prefers_paused_then_running() {
        let v = json!({"turns": [
            {"turn_id": "r1", "state": "running"},
            {"turn_id": "p1", "state": "paused", "resume_token": "tok"},
        ]});
        assert_eq!(restore_target(&v), Some(("p1".to_string(), "paused")));

        let v = json!({"turns": [
            {"turn_id": "r1", "state": "running", "resume_token": "x"},
        ]});
        assert_eq!(restore_target(&v), Some(("r1".to_string(), "running")));

        let v = json!({"turns": [
            {"turn_id": "d1", "state": "done"},
            {"turn_id": "", "state": "running"},
        ]});
        assert_eq!(restore_target(&v), None);
        assert_eq!(restore_target(&json!({})), None);
    }

    #[test]
    fn plan_steps_reads_common_shapes() {
        let arr = r#"[{"title":"读配置"},{"goal":"改代码"},{"action":"跑验证"}]"#;
        assert_eq!(plan_steps(arr), vec!["读配置", "改代码", "跑验证"]);
        let wrapped = r#"{"steps":["a","b"]}"#;
        assert_eq!(plan_steps(wrapped), vec!["a", "b"]);
        assert!(plan_steps("not json").is_empty());
    }

    #[test]
    fn timeline_messages_restores_timeline_in_order() {
        let events = vec![
            evt("chain", json!({"event": "run_start", "prompt": "写个文件"})),
            evt(
                "chain",
                json!({"event": "plan", "plan": r#"[{"title":"读配置"},{"title":"写文件"}]"#}),
            ),
            evt(
                "chain",
                json!({"event": "tools", "tools": [
                    {"tool": "fs_write", "args": "{\"path\":\"a.txt\"}", "result": "ok"},
                ]}),
            ),
            evt(
                "result",
                json!({"event": "run_result", "state": "completed", "text": "已完成。"}),
            ),
        ];
        let msgs = timeline_messages(&events);
        let texts: Vec<&str> = msgs.iter().map(|(_, t)| t.as_str()).collect();
        assert!(texts.contains(&"写个文件"));
        assert!(texts.iter().any(|t| t.contains("已生成 2 步执行计划")));
        assert!(texts.iter().any(|t| t.starts_with("计划 1/2：读配置")));
        assert!(texts.iter().any(|t| t.starts_with("计划 2/2：写文件")));
        assert!(texts.iter().any(|t| t.contains("fs_write")));
        assert!(texts.contains(&"已完成。"));
        assert!(texts.iter().any(|t| t.contains("任务终态：completed")));
        assert_eq!(msgs[0].0, MessageRole::User);
    }

    #[test]
    fn timeline_messages_accepts_string_payload() {
        let events = vec![evt(
            "result",
            json!("{\"event\":\"run_result\",\"state\":\"paused\",\"text\":\"等一等\"}"),
        )];
        let msgs = timeline_messages(&events);
        assert!(msgs
            .iter()
            .any(|(r, t)| *r == MessageRole::Agent && t.as_str() == "等一等"));
    }
}
