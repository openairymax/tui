// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::super::*;

impl App {
    /// 决议一个审批请求（Claude Code 风格权限确认）。
    ///
    /// `decision` ∈ {"allow", "always", "deny"}。`always` 与 `allow` 一样只
    /// 放行本次：CLI 尚未提供会话级总是允许的帧语义，回显里注明，不假装
    /// 已记住。决议帧直达 CLI 并把本地裁决折进投影；写失败按 fail-closed
    /// 处理——工具侧等不到帧会超时拒绝，界面如实标注。
    pub fn approve_request(&mut self, decision: &str) {
        let Some(a) = self.approvals.first() else {
            self.add_message(
                MessageRole::System,
                "当前没有待决议的权限请求。".to_string(),
            );
            return;
        };
        let request_id = a.request_id.clone();
        let tool = a.tool.clone();
        let allow = decision != "deny";
        if let Some(ev) = self.ev.clone() {
            if let Err(e) = ev.answer(&request_id, allow) {
                self.add_message(
                    MessageRole::System,
                    format!(
                        "审批回送失败，工具「{}」将按超时拒绝（fail-closed）：{}",
                        tool, e
                    ),
                );
                self.add_log(
                    "ERROR",
                    format!("权限决议回送失败: {} ({})", request_id, tool),
                );
                self.approvals.remove(0);
                return;
            }
        }
        self.approvals.remove(0);
        let label = if allow {
            "允许本次执行"
        } else {
            "拒绝"
        };
        let tail = if allow {
            if decision == "always" {
                "（会话级总是允许待 CLI 支持，本次仅放行一次）"
            } else {
                ""
            }
        } else {
            "（rejected：用户拒绝）"
        };
        self.add_message(
            MessageRole::System,
            format!("已{label}工具「{}」{tail}", tool),
        );
        self.add_log(
            "INFO",
            format!("权限决议: {} → {} ({})", request_id, label, tool),
        );
    }

    /// 请求中断（§6.2 #6）：Esc 在等待期先呈递「已请求中断…」，再交由
    /// 中止路径清理本地待办。呈递先于结果，用户不必等后端确认。
    pub fn interrupt_task(&mut self) {
        if self.pending.is_none() {
            return;
        }
        self.add_message(MessageRole::System, "已请求中断…".to_string());
        self.abort_task();
    }

    /// 人工中止当前后台请求（Ctrl+X）：取消事件管道在途轮并清理待办状态。
    ///
    /// 取消帧直达 CLI，引擎侧随 SSE 断流释放运行资源；本地游标与 pending
    /// 立即释放，UI 按请求类型回退阶段，交互不挂死。
    pub fn abort_task(&mut self) {
        // 事件管道在途轮：取消帧直达 CLI 收口，本地游标立即释放，避免
        // 取消后的迟到终态被下一轮误当成本轮结果。
        if self.lane.take().is_some() {
            self.lane_tx = None;
            if let Some(ev) = &self.ev {
                if let Err(e) = ev.cancel() {
                    log::warn!("事件管道取消失败：{e}");
                }
            }
        }
        let mut session_id = String::new();
        if let Some(p) = &mut self.pending {
            if let Some(t) = p.task.take() {
                t.abort();
            }
            session_id = p.session_id.clone();
        }
        let (kind, query_id) = self
            .pending
            .take()
            .map(|p| (p.kind, p.query_id))
            .unwrap_or((
                PendingKind::ChatRound {
                    input: String::new(),
                },
                None,
            ));
        // 查询帧轮次（断点查询/纯文本辅助轮）：丢弃可能已落地的应答，避免
        // 残留在查询表里被后续同 id 请求误取。
        if let Some(qid) = query_id {
            let _ = self.take_query(&qid);
        }
        self.loading = false;
        // 中止后保持中止态（状态徽章显示「已中止」）；新交互发起时复位 Running
        self.set_task_control(TaskControl::Aborted);
        log::info!("abort_task: 人工中止（session={}）", session_id);

        // 按请求类型回退阶段，避免停留在等待状态
        match kind {
            PendingKind::GradPlan => {
                // GRAD 生成被中止 → 回到五问齐备后的等待（用户可重发）
                self.set_flow_phase(FlowPhase::GradConfirm);
                self.add_message(
                    MessageRole::System,
                    "流程图生成已中止。输入任意内容可重新生成，或输入「退出」放弃任务。"
                        .to_string(),
                );
            }
            PendingKind::GradConfirm { confirmed } => {
                if confirmed {
                    // 执行轮被中止 → 回到执行阶段，用户可重发指令或宣告完成
                    self.set_flow_phase(FlowPhase::Executing);
                    self.add_message(
                        MessageRole::System,
                        "任务执行已中止。可输入「完成」结束任务，或继续输入指令。".to_string(),
                    );
                } else {
                    self.set_flow_phase(FlowPhase::GradConfirm);
                    self.add_message(MessageRole::System, "流程图修订已中止。".to_string());
                }
            }
            PendingKind::ChatRound { .. } => {
                self.add_message(MessageRole::System, "已中止本次请求。".to_string());
            }
            PendingKind::StreamRound { .. } => {
                self.streaming_text.clear();
                self.stream_reasoning.clear();
                self.add_message(MessageRole::System, "已中止流式回复。".to_string());
            }
            PendingKind::AskGccp { .. } => {
                self.set_flow_phase(FlowPhase::Chat);
                self.add_message(
                    MessageRole::System,
                    "任务事实确认已中止，任务放弃。".to_string(),
                );
                self.task_mode = false;
            }
            PendingKind::TurnState => {
                self.add_message(MessageRole::System, "已中止断点查询。".to_string());
            }
        }
        self.add_log("INFO", "任务已人工中止（Ctrl+X）".to_string());
    }

    /// 标记请求已发出（0.1.18 B2-7）：置 busy 并记录发出时刻。
    ///
    /// 各 dispatch 入口在发起网络请求的同一刻调用，使对话区状态行能在
    /// 首个 busy 帧（主循环 50ms 节拍）即显示「已受理 · N.Ns」——请求
    /// 发出与用户面可见反馈之间不再存在零反馈窗口（V2.3，≤200ms）。
    pub(in crate::app) fn begin_busy(&mut self) {
        self.loading = true;
        self.busy_started = Instant::now();
        self.busy_shown_secs = 0.0;
        self.stats_at_ms = 0;
    }

    /// 空闲态退出任务集（Ctrl+X 二次按下 / 空闲时 Ctrl+X）。
    ///
    /// 与 abort_task 的区别：abort 取消的是"在途请求"，任务集状态保留
    /// （可继续输入指令或宣告完成）；exit_task_mode 直接复位任务集状态
    /// 回到普通对话（task_mode=false / Chat / 清理 DAG），供用户在不
    /// 想继续任务时一键退出——此前任务集一旦进入只能通过「完成」收尾，
    /// 没有快捷键出口。
    pub fn exit_task_mode(&mut self) {
        if !self.task_mode {
            return;
        }
        self.task_mode = false;
        self.set_flow_phase(FlowPhase::Chat);
        self.set_task_control(TaskControl::Running);
        // C-14-07：离开任务集即复位生命周期状态与断点令牌
        self.set_task_state(crate::gccp::TaskState::Executing);
        self.resume_token = None;
        self.gccp.dag = None;
        self.gccp.grad_plan.clear();
        self.add_message(
            MessageRole::System,
            "已退出任务集，回到普通对话。".to_string(),
        );
        self.add_log("INFO", "已退出任务集（Ctrl+X 空闲态）".to_string());
    }

    /// 是否有进行中的后台请求（主循环据此进入渲染等待）。
    pub fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// 取走待投递的会话完成通知（§6.7 #4）：唯一消费点，取走即清零。
    pub fn take_notice(&mut self) -> Option<crate::app::Notice> {
        self.notice.take()
    }

    /// 启动期连接探测（§6.1 #1）：与首帧并发，ping 帧应答落地，不阻塞首绘。
    pub fn probe_connection(&mut self) {
        if self.boot_q {
            return;
        }
        self.boot_attempt = self.boot_attempt.saturating_add(1);
        match self.send_query("boot.ping", "ping", &serde_json::json!({})) {
            Ok(()) => self.boot_q = true,
            Err(e) => self.boot_failed(e),
        }
    }

    /// 一次连接探测失败的统一处置（IS-30）：预算内按退避重试，只有预算
    /// 耗尽才把连接态判为不可达——网关冷启动时的单次失败不落死判。
    fn boot_failed(&mut self, err: String) {
        if self.boot_attempt < crate::engine::link::CONNECT_TRIES {
            let backoff = crate::engine::link::connect_backoff_ms(self.boot_attempt, self.clock_ms);
            self.boot_retry_at = self.clock_ms.saturating_add(backoff);
            log::debug!(
                "连接探测第 {} 次失败，{}ms 后重试：{err}",
                self.boot_attempt,
                backoff
            );
            return;
        }
        self.apply_probe(Err(anyhow!(err)));
    }

    /// 网关经健康 ping 确认存活时补齐连接态（IS-30）：若启动探测已耗尽
    /// 预算判过离线，重置重试计数并补发一次探测，恢复连接态与版本信息。
    pub(in crate::app) fn reprobe_if_offline(&mut self) {
        if !self.connected && !self.boot_q {
            self.boot_attempt = 0;
            self.probe_connection();
        }
    }

    /// 消费启动期连接探测结果：应答到达即热修正连接态。
    pub fn poll_boot(&mut self) {
        if !self.boot_q {
            // 首探失败后的退避重试（IS-30）：到点再发；预算耗尽前不判不可达。
            if self.boot_attempt > 0
                && self.boot_attempt < crate::engine::link::CONNECT_TRIES
                && self.clock_ms >= self.boot_retry_at
            {
                self.probe_connection();
            }
            return;
        }
        match self.take_query("boot.ping") {
            Some(Ok(v)) => {
                self.boot_q = false;
                match serde_json::from_value::<crate::client::HealthResponse>(v) {
                    Ok(health) => {
                        self.boot_attempt = 0;
                        self.apply_probe(Ok(health));
                    }
                    Err(e) => self.boot_failed(format!("健康应答无法解析：{e}")),
                }
            }
            Some(Err(e)) => {
                self.boot_q = false;
                self.boot_failed(e);
            }
            None if !self.pipe_alive() => {
                self.boot_q = false;
                self.boot_failed("事件管道不可用".to_string());
            }
            None => {}
        }
    }

    /// C-19：拉取槽位 effective 快照（与首帧并发，静默不占对话区）。
    ///
    /// 徽标需要「角色 → 实际 model_id」的权威映射，只能来自 llm_d
    /// （model.yaml + env 归并后的结果）；TUI 自己读 model.yaml 会漏掉
    /// env 覆盖与空槽位回落，故统一走 `llm.slots_get`。
    pub fn probe_slots(&mut self) {
        if self.slots_q {
            return;
        }
        match self.send_query("slots.get", "llm.slots_get", &serde_json::json!({})) {
            Ok(()) => self.slots_q = true,
            Err(e) => log::debug!("slots_get 下发失败，徽标退回通用标签: {e}"),
        }
    }

    /// 消费槽位快照；失败静默丢弃（daemon 未起时徽标退回通用标签）。
    pub fn poll_slots(&mut self) {
        if !self.slots_q {
            return;
        }
        match self.take_query("slots.get") {
            Some(Ok(v)) => {
                self.slots_q = false;
                self.absorb_slots(&v);
            }
            Some(Err(e)) => {
                self.slots_q = false;
                log::debug!("slots_get 失败，徽标退回通用标签: {e}");
            }
            None if !self.pipe_alive() => self.slots_q = false,
            None => {}
        }
    }

    /// 吸收 `slots` 对象（slots_get / list_models 同形：角色 → {declared,effective}）。
    pub(crate) fn absorb_slots(&mut self, v: &serde_json::Value) {
        let Some(slots) = v.get("slots").and_then(|s| s.as_object()) else {
            return;
        };
        for (i, role) in ["t2", "t1f", "t1p"].iter().enumerate() {
            if let Some(m) = slots
                .get(*role)
                .and_then(|o| o.get("effective"))
                .and_then(|m| m.as_str())
            {
                self.slot_models[i] = m.to_string();
            }
        }
        self.slots_degraded = v.get("degraded").and_then(|d| d.as_bool()).unwrap_or(false);
    }

    /// 应用探测结果：连接态/版本/状态条/日志的唯一改写落点。
    ///
    /// 同一份真实探测同时回填健康表（U12）：连接态与健康表同源，不会出现
    /// 「状态条已连接、健康面板显示不可达」的自相矛盾。
    pub(in crate::app) fn apply_probe(&mut self, result: Result<crate::client::HealthResponse>) {
        let ok = result.is_ok();
        let mut err: Option<String> = None;
        match result {
            Ok(health) => {
                self.connected = true;
                self.gateway_version = health.version.clone();
                let ver = health.version.as_deref().unwrap_or(env!("AIRY_RT_VERSION"));
                self.status_message = format!("Connected to AgentRT v{ver}");
                self.add_log("INFO", format!("已连接网关 v{ver}"));
            }
            Err(e) => {
                self.connected = false;
                self.gateway_version = None;
                self.status_message = format!("Gateway unreachable: {}", e);
                self.add_log("ERROR", format!("网关不可达：{}", e));
                err = Some(e.to_string());
            }
        }
        self.note_dep("gateway", ok, self.clock_ms, err.as_deref());
        let resynced = self
            .health
            .deps()
            .iter()
            .filter(|d| d.up)
            .count()
            .try_into()
            .unwrap_or(u32::MAX);
        self.link.observe(ok, resynced);
        self.sync_banner(self.clock_ms);
        self.mark_landed(Lane::Poll);
    }
}
