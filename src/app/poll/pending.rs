// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use crate::app::command::OpsStage;
use crate::engine::grid;

use super::super::*;

impl App {
    /// 摘取 /chain 的查询应答并渲染进对话区（观察面读经 query 帧）。
    pub fn poll_chain(&mut self) {
        let Some(list) = self.chain_pending else {
            return;
        };
        let id = if list { "chain.tasks" } else { "chain.replay" };
        let Some(reply) = self.take_query(id) else {
            // 管道已退出：应答永远不会到达，清掉在途标记，避免命令永久卡住
            if !self.pipe_alive() {
                self.chain_pending = None;
            }
            return;
        };
        self.chain_pending = None;
        self.mark_landed(Lane::Poll);
        match reply {
            Ok(v) if list => {
                let tasks: Vec<HallTask> = v
                    .get("tasks")
                    .and_then(|t| serde_json::from_value(t.clone()).ok())
                    .unwrap_or_default();
                if tasks.is_empty() {
                    self.add_message(
                        MessageRole::System,
                        "决策链为空：暂无任务文件（$AIRY_HOME/data/agentrt/hall）。".to_string(),
                    );
                    return;
                }
                let mut text = format!("任务列表（{} 个，最新在前）", tasks.len());
                for t in tasks.iter().take(20) {
                    text.push_str(&format!(
                        "\n  {} · {} 事件 · {}",
                        t.task_id, t.event_count, t.latest_ts
                    ));
                }
                if tasks.len() > 20 {
                    text.push_str(&format!(
                        "\n  … 另有 {} 个（/chain <task_id> 查看决策链）",
                        tasks.len() - 20
                    ));
                } else {
                    text.push_str("\n  /chain <task_id> 查看决策链");
                }
                self.add_message(MessageRole::System, text);
            }
            Ok(v) => {
                let events: Vec<HallEvent> = v
                    .get("events")
                    .and_then(|e| serde_json::from_value(e.clone()).ok())
                    .unwrap_or_default();
                let tid = self.chain_task.clone();
                if events.is_empty() {
                    self.add_message(
                        MessageRole::System,
                        format!("决策链为空：任务「{}」暂无事件。", tid),
                    );
                    return;
                }
                let mut text = format!("决策链「{}」（{} 条事件，gseq 因果序）", tid, events.len());
                for e in events.iter().take(64) {
                    text.push_str(&format!("\n  {}", crate::panels::events::event_line(e, 96)));
                }
                if events.len() > 64 {
                    text.push_str(&format!(
                        "\n  … 另有 {} 条（详见 F7 事件流面板）",
                        events.len() - 64
                    ));
                }
                self.add_message(MessageRole::System, text);
            }
            Err(e) if list => {
                self.add_message(MessageRole::System, format!("任务列表读取失败：{}", e));
            }
            Err(e) => {
                self.add_message(MessageRole::System, format!("决策链读取失败：{}", e));
            }
        }
    }

    /// 消费运维命令的查询应答并渲染进对话区。
    ///
    /// 两类在途：/daemons（每域一条 `ops.daemon.{i}`，收齐后一次性成表）
    /// 与通用单方法（`ops.call`）。应答按 id 摘取；管道已退出则如实报错，
    /// 不让命令卡在「检查中」。
    pub fn poll_ops(&mut self) {
        match self.ops_q.take() {
            None => {}
            Some(OpsStage::Call) => match self.take_query("ops.call") {
                Some(Ok(v)) => {
                    self.mark_landed(Lane::Poll);
                    // C-19：/models 与 /rpc llm.slots_get 同一份带 slots 的结果，
                    // 顺手刷新徽标判据，避免用户必须重启 TUI 才看到新槽位。
                    self.absorb_slots(&v);
                    let pretty = serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                    self.add_message(
                        MessageRole::System,
                        format!("{} 结果：\n{}", self.ops_label, pretty),
                    );
                }
                Some(Err(e)) => {
                    self.mark_landed(Lane::Poll);
                    self.add_message(
                        MessageRole::System,
                        format!("{} 调用失败：{}", self.ops_label, e),
                    );
                }
                None if !self.pipe_alive() => {
                    self.add_message(
                        MessageRole::System,
                        format!("{} 调用失败：事件管道不可用", self.ops_label),
                    );
                }
                None => self.ops_q = Some(OpsStage::Call),
            },
            Some(st @ OpsStage::Daemons { .. }) => self.poll_ops_daemons(st),
        }
    }

    /// /daemons 聚合应答收集：全部到齐后一次性渲染，缺应答保留在途。
    fn poll_ops_daemons(&mut self, st: OpsStage) {
        let OpsStage::Daemons {
            mut pending,
            mut results,
        } = st
        else {
            return;
        };
        let mut i = 0;
        while i < pending.len() {
            if let Some(r) = self.take_query(&pending[i].1) {
                let (ns, _) = pending.remove(i);
                results.push((ns, r));
            } else {
                i += 1;
            }
        }
        if pending.is_empty() {
            self.mark_landed(Lane::Poll);
            self.land_ops_daemons(results);
            return;
        }
        if !self.pipe_alive() {
            self.add_message(MessageRole::System, "daemon 检查失败：事件管道不可用".to_string());
            return;
        }
        self.ops_q = Some(OpsStage::Daemons { pending, results });
    }

    /// /daemons 结果落地：在线统计 + 健康表回填 + 对话区成表。
    fn land_ops_daemons(&mut self, results: Vec<(String, Result<serde_json::Value, String>)>) {
        let online = results.iter().filter(|(_, r)| r.is_ok()).count();
        let mut text = format!("daemon 在线状态（{} / {} 在线）", online, results.len());
        for (ns, r) in results {
            // /daemons 与 5s 保活探测同源（都是真实查询），结果一并回填
            // 健康表；只在状态迁移时记错误，避免重复刷屏。
            let ok = r.is_ok();
            let err = r.as_ref().err().cloned();
            self.note_dep(&ns, ok, self.clock_ms, err.as_deref());
            let (icon, st) = if ok {
                ("✓", "在线")
            } else {
                ("✗", "离线")
            };
            text.push_str(&format!("\n  {} {} {}", icon, st, ns));
        }
        self.sync_banner(self.clock_ms);
        self.add_message(MessageRole::System, text);
    }

    /// 主循环轮询：后台请求完成则应用结果（返回是否有待办请求，供渲染循环判断）。
    ///
    /// 流式请求（StreamRound）：先消费 mpsc 增量块实时追加到 streaming_text，
    /// 再检查 oneshot 完整结果（结束信号）——**结果到达即落定**，不受上屏
    /// 动画进度影响（0.1.18 B2-6）。
    ///
    /// `approvals_due` 由主循环传入（`Beats::has(Beat::Approvals)`）：审批轮询
    /// 节拍归 L4 调度表，此处不再自持 1.5s 节流时钟（0.1.18 §5A.3 W4）。
    pub fn poll_pending(&mut self, approvals_due: bool) -> bool {
        // 审批轮询：请求在途时查询 tool.pending（在借用 self.pending 前调用，
        // 且 poll_approvals 内部自判 pending 是否存在）
        self.poll_approvals(approvals_due);
        // 取走 pending 持有所有权：消费过程中需要调用 `&mut self` 方法记落地
        // 档位，借用 `self.pending` 会产生冲突；未落定路径原样放回。
        let Some(mut p) = self.pending.take() else {
            return false;
        };
        // ── 流式增量消费：SSE 块 → 控制面净化 → streaming_text ──
        // 0.1.18 B3（V3.1）：增量块经 StreamSanitizer 剥离 [MODE:*] 标记与
        // 元话语后再上屏——流式中间态零协议渲染；剥出文本暂存 protocol_buf，
        // 落定时入 F3 诊断通道（settle_stream_tail）。
        if let Some(stream_rx) = &mut p.stream_rx {
            let mut got = false;
            while let Ok(chunk) = stream_rx.try_recv() {
                got = true;
                let (clean, _) = self.stream_sanitizer.feed(&chunk);
                self.streaming_text.push_str(&clean);
            }
            if got {
                self.mark_landed(Lane::Stream);
                log::trace!("stream chunk: total={} chars", self.streaming_text.len());
            }
        }
        // ── 上屏（0.1.18 §5A.3 W4 B2）：本地打字机已移除 ──
        // 增量到达即整块上屏，不引入任何附加上屏延迟；逐字观感由服务端真流式
        // （complete→complete_stream）给出。上屏与落定同刻，无动画门控。
        // ── 流式工具事件消费：tool_call/tool_result → 工具状态行 ──
        if let Some(tool_rx) = &mut p.tool_rx {
            while let Ok(evt) = tool_rx.try_recv() {
                self.mark_landed(Lane::Stream);
                // 思考链事件（__airy_evt:reasoning）→ 追加到 stream_reasoning
                // （增量块；gateway 逐块透传，实时上屏 + 落定折叠）
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&evt) {
                    if v.get("__airy_evt").and_then(|k| k.as_str()) == Some("reasoning") {
                        if let Some(c) = v.get("content").and_then(|c| c.as_str()) {
                            if self.stream_reasoning.is_empty() {
                                self.stream_reasoning_start = Some(Instant::now());
                            }
                            self.stream_reasoning.push_str(c);
                        }
                        // 2.3.14：思考链模型轨（t2/t1-f/t1-p → Dual Slow/Fast/Prof Think）
                        if let Some(m) = v.get("model").and_then(|m| m.as_str()) {
                            self.stream_reasoning_model = m.to_string();
                        }
                        continue;
                    }
                    // 2.1.1.5：usage 事件（llm_d 流式尾帧真实 token 消耗，gateway
                    // 透传）→ 累加到会话级统计（TUI 英雄区 tok/$ 实时真实）。
                    if v.get("__airy_evt").and_then(|k| k.as_str()) == Some("usage") {
                        if let Some(t) = v.get("total_tokens").and_then(|t| t.as_u64()) {
                            self.tokens += t;
                        }
                        if let Some(c) = v.get("cost_usd").and_then(|c| c.as_f64()) {
                            self.cost += c;
                        }
                        continue;
                    }
                    // 0.1.8：error 事件（gateway 把 llm_d 错误信封/不可达转为
                    // 可读文本）→ 记录后由 apply_stream_result 以失败形式呈现。
                    if v.get("__airy_evt").and_then(|k| k.as_str()) == Some("error") {
                        if let Some(m) = v.get("message").and_then(|m| m.as_str()) {
                            if self.stream_error.is_none() {
                                self.stream_error = Some(m.to_string());
                            }
                        }
                        continue;
                    }
                    // C-15：task_state 事件驱动任务状态机（阶段渲染）；
                    // needs_intent 已在客户端转译为结果字段，不上工具通道。
                    if v.get("__airy_evt").and_then(|k| k.as_str()) == Some("task_state") {
                        if let Some(state) = v.get("state").and_then(|s| s.as_str()) {
                            self.observe_task_state(state);
                            log::debug!("task_state 事件: {state}");
                        }
                        continue;
                    }
                }
                if let Some(line) = App::render_tool_event(&evt) {
                    self.stream_tool_events.push(line);
                }
            }
        }
        // 消费后台结果：服务水平结果到达即落定（0.1.18 B2-6）——不再等待
        // 打字机 reveal 追平。动画只作用于流式期间，**不构成落定门控**：
        // 关闭动画（默认）时上屏与落定同刻；开启动画时落定会丢弃未播完的
        // 余量，用户感知为"结果到达即完成"，而非"等动画播完"。
        // D-15：查询帧轮次（TurnState / 纯文本辅助轮）的结果来自 query_result
        // 应答（不经 oneshot）。应答未到即原样放回；管道已退出则按失败落定，
        // 避免 loading 悬死。
        let outcome = if let Some(qid) = p.query_id.clone() {
            let turns = matches!(&p.kind, PendingKind::TurnState);
            match self.take_query(&qid) {
                Some(Ok(v)) if turns => PendingOutcome::Turns(Ok(v)),
                Some(Ok(v)) => PendingOutcome::Run(super::super::query::complete_reply(&v)),
                Some(Err(e)) if turns => PendingOutcome::Turns(Err(anyhow!(e))),
                Some(Err(e)) => PendingOutcome::Run(Err(anyhow!(e))),
                None if !self.pipe_alive() => {
                    let e = anyhow!("事件管道不可用");
                    if turns {
                        PendingOutcome::Turns(Err(e))
                    } else {
                        PendingOutcome::Run(Err(e))
                    }
                }
                None => {
                    self.pending = Some(p);
                    return true;
                }
            }
        } else {
            match p.rx.try_recv() {
                Ok(o) => o,
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    self.pending = Some(p);
                    return true;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    PendingOutcome::Run(Err(anyhow!("LLM 后台任务异常终止")))
                }
            }
        };
        // 取走 kind（p 已具所有权），先清 loading，再应用结果；pending 在上方
        // take 时即已腾空。
        self.mark_landed(Lane::Stream);
        let kind = std::mem::replace(
            &mut p.kind,
            PendingKind::ChatRound {
                input: String::new(),
            },
        );
        self.loading = false;
        self.set_task_control(TaskControl::Running);
        log::info!("poll_pending: 消费后台请求结果（kind={:?}）", kind);
        // 会话完成通知（§6.7 #4）：只在对话回合落定时生产，内部多步请求
        // （GRAD/GCCP/蒸馏）不逐段打扰；正文按成功/失败区分。
        let chat_landed = matches!(
            &kind,
            PendingKind::ChatRound { .. } | PendingKind::StreamRound { .. }
        );
        if chat_landed {
            let secs = self.turn_started.elapsed().as_secs_f64();
            let body = match &outcome {
                PendingOutcome::Run(Ok(_)) => format!("回合完成 · {secs:.1}s"),
                _ => format!("回合失败 · {secs:.1}s"),
            };
            self.notice = Some(crate::app::Notice {
                title: "Airymax".to_string(),
                body,
            });
        }
        // 回合计时结算：回合分隔线展示本回合耗时（Worked for Ns）
        self.last_turn_elapsed = Some(self.turn_started);
        self.apply_result(kind, outcome);
        // 会话落盘（0.1.20 TUI 缺口②）：对话回合落定即写 sessions.json——
        // 变更即存覆盖崩溃/强杀出口，退出路径（shutdown/F8）只是补充。
        if chat_landed {
            self.persist_tabs();
        }
        self.pending.is_some()
    }

    /// 审批同步：把事件投影里的待批行同步到界面队列。
    ///
    /// 审批请求由 CLI 经事件流（control_request）直达，投影按 request_id
    /// 建行；本地决议把 Answer 折回投影，行随即收口。不再向网关轮询
    /// pending，也不存在「渠道故障」这条独立失败路径——管道断了事件流
    /// 本身就会停，队列随运行结束一并清空。
    ///
    /// `due` 为 L4 调度表给出的 `Beat::Approvals` 到期信号：只门控快照
    /// 读取（克隆整份投影有成本），不是数据可用性的前提。
    pub(in crate::app) fn poll_approvals(&mut self, due: bool) {
        if self.pending.is_none() || !due {
            return;
        }
        let Some(ev) = self.ev.clone() else {
            return;
        };
        let proj = ev.snapshot();
        for r in proj.approvals().pending() {
            if self.approvals.iter().any(|x| x.request_id == r.id) {
                continue;
            }
            self.mark_landed(Lane::Poll);
            self.approvals.push(PendingApproval {
                request_id: r.id.clone(),
                tool: r.tool.clone(),
                agent_id: String::new(),
                params: r.target.clone(),
                created_at: Some(r.asked),
            });
            self.add_message(
                MessageRole::System,
                format!(
                    "工具「{}」请求权限执行（参数: {}）\n按 y=允许本次 · a=允许本次（总是待支持） · n=拒绝（Esc 拒绝）",
                    r.tool,
                    grid::clip(&r.target, 160)
                ),
            );
            self.add_log("INFO", format!("权限审批待决议: {} ({})", r.tool, r.id));
        }
    }

    /// 应用后台请求结果（按请求类型分派）。
    pub(in crate::app) fn apply_result(&mut self, kind: PendingKind, outcome: PendingOutcome) {
        match kind {
            PendingKind::ChatRound { input } => {
                if let PendingOutcome::Run(res) = outcome {
                    self.apply_chat_result(input, res);
                }
            }
            PendingKind::StreamRound { input } => {
                if let PendingOutcome::Run(res) = outcome {
                    self.apply_stream_result(input, res);
                }
            }
            PendingKind::AskGccp { round } => {
                if let PendingOutcome::Run(res) = outcome {
                    self.apply_ask_gccp(round, res);
                }
            }
            PendingKind::GradPlan => {
                if let PendingOutcome::Run(res) = outcome {
                    self.apply_grad_plan(res);
                }
            }
            PendingKind::GradConfirm { confirmed } => {
                if let PendingOutcome::Run(res) = outcome {
                    self.apply_grad_confirm(confirmed, res);
                }
            }
            PendingKind::TurnState => {
                if let PendingOutcome::Turns(res) = outcome {
                    self.apply_turn_state(res);
                }
            }
        }
    }
}
