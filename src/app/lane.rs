// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 事件管道运行轮：TUI 经 airy_cli 事件流下发运行、消费投影增量，终态并入
// 既有 pending 落定通道。事件管道是运行轮的唯一通道，不可用时本轮如实中止。

use serde_json::{json, Value};

use crate::client::event::EventClient;
use crate::client::RunResponse;
use crate::engine::event::pipe::Spec;
use crate::engine::project::{msgs::Kind, tools::Status, Phase};

use super::*;

/// 一轮的下发参数，与事件帧 opts 同构：历史、续跑令牌、GCCP 答案与编排
/// spec 都随帧下发。运行入口只此一处，客户端不再按语义预先分流。
#[derive(Default)]
pub(super) struct TurnArgs {
    /// 完整对话历史（OpenAI messages 数组，末条 user 为本轮输入）
    pub messages: Option<Value>,
    /// 预算暂停后的断点续跑令牌（携带时按令牌内的步骤摘要续跑）
    pub resume: Option<String>,
    /// GCCP 两段式交互第二段答案（JSON 文本）
    pub gccp_answers: Option<String>,
    /// agent 编排 spec（任务执行场景由 gateway 走 spawn+invoke）
    pub agent: Option<Value>,
    /// GRAD 结构化完成判据（JSON 数组文本；服务端判据门禁与 verifier 复核）
    pub success_criteria: Option<String>,
    /// 已确认任务的继续执行标记（GCCP 通过后重提同一 prompt）
    pub confirmed: bool,
    /// 显式运行模式（task 等）；续跑固定按 task 下发
    pub mode: Option<&'static str>,
}

/// 在途轮：起始水位 + 已消费游标（认知行 / 工具行状态）。
///
/// 投影跨轮累积，游标只记"本轮已上屏到哪里"；水位用于区分上一轮的终态
/// 与本轮的新终态——否则新轮下发后、run_start 到达前会把旧终态当成本轮结果。
pub(super) struct LaneTurn {
    base: u64,
    msgs: usize,
    tools: Vec<Status>,
    final_text: String,
    /// 本轮会话号：服务端终态 data 段未带时据此补齐（结果结构必填）
    sid: String,
}

impl App {
    /// 挂接事件管道（启动期一次）。失败不静默：保留原因供诊断，运行轮
    /// 在管道恢复前如实中止，不静默改走其他通道。
    pub fn attach_lane(&mut self) -> bool {
        match EventClient::start(&Spec::cli()) {
            Ok(ev) => {
                log::info!("事件管道已挂接（pid={}）", ev.pid());
                self.ev = Some(ev);
                self.lane_err = None;
                // 管道就绪即水合记忆/技能镜像（一条 mem.recent 喂两个镜像）
                self.refresh_mem_mirrors();
                self.refresh_toolcat();
                true
            }
            Err(e) => {
                log::warn!("事件管道挂接失败：{e}");
                self.lane_err = Some(e.to_string());
                self.ev = None;
                false
            }
        }
    }

    /// 经事件管道发起一轮：`opts` 与流式入口的参数同构（goal/mode 由 CLI
    /// 赋值，调用方不重复给）。返回 false 表示管道不可用，本轮不成立。
    pub(super) fn start_lane_turn(&mut self, kind: PendingKind, prompt: &str, opts: Value) -> bool {
        let Some(ev) = self.ev.as_ref() else {
            return false;
        };
        if !ev.alive() {
            self.lane_err = Some("事件管道已退出".to_string());
            self.ev = None;
            log::warn!("事件管道已退出，本轮不下发");
            return false;
        }
        let start = ev.snapshot();
        let base = start.seq();
        let msgs = start.msgs().rows().len();
        let tools: Vec<Status> = start.tools().rows().iter().map(|r| r.status).collect();
        let sent = ev.prompt(prompt, Some(&opts));
        if let Err(e) = sent {
            self.lane_err = Some(e.to_string());
            self.ev = None;
            log::warn!("事件管道下发失败：{e}，本轮不下发");
            return false;
        }
        let sid = opts
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending = Some(PendingTurn {
            rx,
            kind,
            task: None,
            session_id: sid.clone(),
            stream_rx: None,
            tool_rx: None,
            query_id: None,
        });
        self.lane = Some(LaneTurn {
            base,
            msgs,
            tools,
            final_text: String::new(),
            sid,
        });
        self.lane_tx = Some(tx);
        self.clear_stream();
        self.run_tl.clear();
        self.stream_error = None;
        self.begin_busy();
        self.set_task_control(TaskControl::Running);
        true
    }

    /// 统一运行入口：把本轮参数装成事件帧 opts 后经管道下发。管道不可用
    /// 即本轮不可运行——TUI 不自持协议客户端，也不静默改走别的通道。
    pub(super) fn start_turn(&mut self, kind: PendingKind, prompt: &str, args: TurnArgs) -> bool {
        let sid = self.current_conv();
        let mut opts = serde_json::Map::new();
        if !self.agent_file.is_empty() {
            opts.insert("agent_file".into(), json!(&self.agent_file));
        }
        opts.insert("interactive".into(), json!(true));
        opts.insert("session_id".into(), json!(&sid));
        if !self.model.is_empty() {
            opts.insert("model".into(), json!(&self.model));
        }
        if let Some(m) = &args.messages {
            opts.insert("messages".into(), m.clone());
        }
        if let Some(a) = &args.gccp_answers {
            opts.insert("gccp_answers".into(), json!(a));
        }
        if let Some(a) = &args.agent {
            opts.insert("agent".into(), a.clone());
        }
        if let Some(c) = &args.success_criteria {
            // 判据按 JSON 数组下发；解析失败降级为原文字符串，交由服务端拒绝
            let v = serde_json::from_str::<Value>(c).unwrap_or_else(|_| json!(c));
            opts.insert("success_criteria".into(), v);
        }
        if let Some(tok) = &args.resume {
            // 续跑=已确认任务的继续执行，与 CLI 续跑入口同一语义
            opts.insert("resume_token".into(), json!(tok));
            opts.insert("mode".into(), json!("task"));
            opts.insert("gccp_confirmed".into(), json!(true));
        } else if let Some(m) = args.mode {
            opts.insert("mode".into(), json!(m));
        }
        if args.confirmed {
            opts.insert("gccp_confirmed".into(), json!(true));
        }
        // 懒重挂（0.1.21）：poll_backend 判死后句柄已清，发起新轮时先尝试
        // 重建管道；瞬时崩溃在此自愈，重建失败则沿用下方既有报错路径。
        if self.ev.is_none() {
            self.attach_lane();
        }
        if self.start_lane_turn(kind, prompt, Value::Object(opts)) {
            return true;
        }
        let why = self
            .lane_err
            .clone()
            .unwrap_or_else(|| "未挂接事件管道".to_string());
        self.add_message(
            MessageRole::System,
            format!("事件管道不可用（{why}）：本轮已中止。"),
        );
        self.loading = false;
        false
    }

    /// 空闲期后端回收（0.1.21）：后端子进程先亡时收割并释放句柄。
    ///
    /// 此前 `alive()` 只在在途轮内被查（start_lane_turn / poll_lane），
    /// 空闲期后端死亡既无人收割（留僵尸）也无任何提示，管道静默失效。
    /// 本方法每拍由主循环调用：`try_wait` 微秒级；死亡即留原因、弹提示，
    /// 并交由下一次 `start_turn` 懒重挂（瞬时崩溃可自愈，不吞轮次）。
    pub fn poll_backend(&mut self) {
        let Some(ev) = self.ev.clone() else {
            return;
        };
        let mut critical = None;
        for line in ev.drain_stderr() {
            if line.level == "ERROR" {
                critical = Some(line.text.clone());
            }
            self.add_log(line.level, format!("airy_cli: {}", line.text));
        }
        if let Some(text) = critical {
            self.toast(format!("CLI 错误：{}", crate::engine::grid::clip(&text, 80)));
        }
        if ev.alive() {
            return;
        }
        let pid = ev.pid();
        let why = ev
            .status()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "未知".to_string());
        log::warn!("事件源子进程已退出（pid={pid}，{why}），已收割，待下轮重挂");
        self.lane_err = Some(format!("事件管道已退出（{why}）"));
        self.ev = None;
        self.toast(format!("事件管道已退出（{why}），下一轮自动重挂"));
    }

    /// 消费事件投影：增量上屏、工具行收尾、终态并入 pending 落定通道。
    pub fn poll_lane(&mut self) {
        let Some(mut t) = self.lane.take() else {
            return;
        };
        let Some(ev) = self.ev.clone() else {
            self.settle_lane(Err(anyhow!("事件管道已断开")));
            return;
        };
        if !ev.alive() {
            self.lane_err = Some("事件管道已退出".to_string());
            self.ev = None;
            self.settle_lane(Err(anyhow!("事件管道已退出")));
            return;
        }
        let snap = ev.snapshot();
        // X6-02a：时间线随投影每拍重折——三表已在归并里排好依赖序，
        // 渲染层不自己排序，也不再维护第四份状态。
        self.run_tl = snap.timeline();
        self.absorb_rows(&mut t, &snap);
        self.absorb_tools(&mut t, &snap);
        // 水位未推进说明本轮还没开始：上一轮的终态不属于本轮，不得提前落定
        if snap.seq() <= t.base {
            self.lane = Some(t);
            return;
        }
        // 门禁优先于终态与断流：服务端给出 needs_intent/needs_criteria 后会
        // 关闭 run-stream 等待客户端确认，这是本轮的停等收口而非失败。
        let gate = ev.take_gate().map(|g| (g.name, g.payload));
        let res = match (gate, snap.terminal(), snap.fault()) {
            (Some((name, payload)), _, _) => {
                let mut v = json!({});
                if !t.final_text.is_empty() {
                    v["response"] = json!(t.final_text);
                }
                v[name.as_str()] = payload;
                lane_result(&v.to_string(), &t.final_text, &t.sid)
            }
            (None, Some(raw), _) => lane_result(raw, &t.final_text, &t.sid),
            (None, None, Some(f)) => Err(RunFault {
                reason: f.reason.clone(),
                text: f.text.clone(),
            }
            .into()),
            (None, None, None) if snap.phase() == Phase::Closed => {
                let mut v = json!({});
                if !t.final_text.is_empty() {
                    v["response"] = json!(t.final_text);
                }
                lane_result(&v.to_string(), &t.final_text, &t.sid)
            }
            _ => {
                self.lane = Some(t);
                return;
            }
        };
        self.settle_lane(res);
    }

    /// 认知增量：正文/思考链按到达顺序追加，终局消息留作数据缺省时的回填。
    fn absorb_rows(&mut self, t: &mut LaneTurn, snap: &crate::engine::project::Projection) {
        let rows = snap.msgs().rows();
        for m in &rows[t.msgs..] {
            match m.kind {
                Kind::Delta => self.streaming_text.push_str(&m.text),
                Kind::Think => self.stream_reasoning.push_str(&m.text),
                Kind::Final => t.final_text = m.text.clone(),
                _ => {}
            }
        }
        t.msgs = rows.len();
    }

    /// 工具行：新行上屏调用行，状态迁移到收尾时补一行结果（与原 SSE 口径一致）。
    fn absorb_tools(&mut self, t: &mut LaneTurn, snap: &crate::engine::project::Projection) {
        let rows = snap.tools().rows();
        for (i, row) in rows.iter().enumerate() {
            let prev = t.tools.get(i).copied();
            if prev.is_none() {
                self.stream_tool_events
                    .push(crate::app::toolcat::event_line(&row.name, &row.args, true));
                t.tools.push(row.status);
                continue;
            }
            if prev != Some(row.status) && row.status != Status::Running {
                let label = crate::app::toolcat::label(&row.name);
                let line = if row.status == Status::Ok {
                    format!("{label} 完成")
                } else {
                    format!("{label}（失败）{}", first_err(&row.text))
                };
                self.stream_tool_events.push(line);
                t.tools[i] = row.status;
            }
        }
    }

    /// 终态落定：经 pending 通道交给既有 apply 路径，轮状态一并释放。
    fn settle_lane(&mut self, res: Result<RunResponse>) {
        self.lane = None;
        self.mark_landed(Lane::Stream);
        if let Some(tx) = self.lane_tx.take() {
            let _ = tx.send(PendingOutcome::Run(res));
        } else if let Some(p) = self.pending.take() {
            // 通道缺失（启动期异常）也得把本轮应用掉，不能让 loading 悬死
            self.apply_result(p.kind, PendingOutcome::Run(res));
        } else {
            self.loading = false;
        }
    }
}

/// 终态载荷 → 结构化结果：会话号与 response 为结构必填，缺失时按本轮补齐
/// （服务端 run_end 的 data 段只带统计量，身份在帧信封上）；状态缺省按完成计。
fn lane_result(raw: &str, final_text: &str, sid: &str) -> Result<RunResponse> {
    let mut v: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    if v.get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        v["session_id"] = json!(sid);
    }
    if v.get("response").is_none() {
        v["response"] = json!(final_text);
    }
    // GCCP 交互轮：服务端两键任一为真即进入问答轮（agent_d 同时下发
    // gccp_need_interaction 与 interaction_required，旧守护进程只有后者）。
    let need = ["gccp_need_interaction", "interaction_required"]
        .iter()
        .any(|k| v.get(*k).and_then(Value::as_bool).unwrap_or(false));
    if let Some(q) = v.get("gccp_questions") {
        let parsed = serde_json::from_value::<Vec<crate::client::GccpQuestion>>(q.clone());
        if parsed.is_err() {
            // 问题集形态不合法时清空，不让交互轮拖垮整个终态解析。
            if let Some(o) = v.as_object_mut() {
                o.remove("gccp_questions");
            }
        }
    }
    let mut r: RunResponse =
        serde_json::from_value(v).map_err(|e| anyhow!("终态载荷无法解析：{e}"))?;
    if need {
        r.gccp_need_interaction = true;
    }
    Ok(r)
}

/// 失败摘要首行（≤80 字符），与流式工具事件同一口径。
fn first_err(text: &str) -> String {
    let line: String = text.lines().next().unwrap_or("").chars().take(80).collect();
    if line.is_empty() {
        String::new()
    } else {
        format!(" · {line}")
    }
}

#[cfg(test)]
mod tests {
    use super::lane_result;
    use crate::client::event::EventClient;
    use crate::engine::event::pipe::Spec;

    use super::*;

    /// 终态 data 段只带统计量：会话号与正文由本轮补齐，结构解析不得失败。
    #[test]
    fn lane_result_fills_identity() {
        let r = lane_result(r#"{"status":"completed"}"#, "", "sess-1").unwrap();
        assert_eq!(r.session_id, "sess-1");
        assert_eq!(r.response, "");
    }

    /// GCCP 交互轮：旧守护进程只下发 interaction_required，新键两键任一
    /// 为真都要进入问答轮，问题集完整保留。
    #[test]
    fn lane_result_maps_interaction_fields() {
        let raw = r#"{"status":"paused","interaction_required":true,
            "gccp_questions":[{"id":"q1","question":"目标语言？","hint":"","required":true}]}"#;
        let r = lane_result(raw, "", "sess-1").unwrap();
        assert!(r.gccp_need_interaction);
        assert_eq!(r.gccp_questions.len(), 1);
        assert_eq!(r.gccp_questions[0].id, "q1");

        let raw = r#"{"status":"paused","gccp_need_interaction":true,
            "gccp_questions":"not-an-array"}"#;
        let r = lane_result(raw, "", "sess-1").unwrap();
        assert!(r.gccp_need_interaction);
        assert!(r.gccp_questions.is_empty());
    }

    /// 握手后退出的子进程（后端先亡）：空闲期 poll_backend 必须判死、收割、
    /// 留原因并释放句柄——僵尸不得滞留，管道不得静默失效。
    ///
    /// 子进程必须先收下 hello 再退出：若直接 exit 0，`EventClient::start`
    /// 写握手的时机与子进程退出竞争，EPIPE 会让测试在起客户端处就失败，
    /// 测不到 poll_backend 的回收路径。读一行即退出与生产的「先握手、后
    /// 断流」次序一致，回收断言才是确定性的。
    #[cfg(any(unix, windows))]
    fn quick_exit_spec() -> Spec {
        #[cfg(unix)]
        {
            Spec::new("sh", &["-c", "read -r _; exit 0"])
        }
        #[cfg(windows)]
        {
            Spec::new("cmd", &["/C", "set /p _= & exit /b 0"])
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn poll_backend_reaps_dead_child_and_leaves_reason() {
        let _home = crate::test_env::Home::new("lane-backend");
        let mut app = App::new("agents/main.agent.yaml");
        app.ev = Some(EventClient::start(&quick_exit_spec()).expect("事件客户端可起"));

        // 活着时不得误判；退出后在限期内必须被空闲期轮询回收。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.ev.is_some() && std::time::Instant::now() < deadline {
            app.poll_backend();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.ev.is_none(), "后端死亡须被空闲期回收");
        let why = app.lane_err.as_deref().unwrap_or_default();
        assert!(
            why.contains("事件管道已退出"),
            "原因须落 lane_err，实际：{why:?}"
        );

        // 再次轮询不得复活句柄、不得恐慌（幂等）。
        app.poll_backend();
        assert!(app.ev.is_none());
    }
}
