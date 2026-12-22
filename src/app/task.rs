// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 对话与任务提交：输入分发、回合记录、流式与阻塞结果落盘。

use super::context::HistoryPolicy;
use super::*;

impl App {
    /// 切换任务流阶段并记录日志。
    ///
    /// 阶段迁移是排查任务流问题的关键节点：Chat → GCCP → GRAD → Executing，
    /// 每次迁移都留下 info 级埋点（含来源/目标阶段与中文名），便于事后回溯。
    pub(super) fn set_flow_phase(&mut self, to: FlowPhase) {
        let from = self.flow_phase;
        if from != to {
            log::info!("flow_phase: {:?} -> {:?}（{}）", from, to, to.label());
            self.flow_phase = to;
        }
    }

    /// 切换任务控制状态并记录日志。
    ///
    /// 人工中止（Ctrl+X）/ 暂停（Ctrl+Z）/ 恢复 / 自然完成都会经过此处，
    /// 状态迁移是任务控制问题排查的关键节点。
    pub(super) fn set_task_control(&mut self, to: TaskControl) {
        let from = self.task_control;
        if from != to {
            log::info!("task_control: {:?} -> {:?}（{}）", from, to, to.label());
            self.task_control = to;
        }
    }

    /// 任务集状态迁移（C-14-07）唯一入口：记录迁移轨迹，供事故复盘对账。
    /// D-13：状态事实源只在服务端（task_state 事件 + agent.turns 断点），
    /// 本地不再落盘第二份状态；重启恢复见 task_store.rs 的服务端查询。
    pub(super) fn set_task_state(&mut self, to: TaskState) {
        let from = self.task_state;
        if from != to {
            log::info!("task_state: {:?} -> {:?}（{}）", from, to, to.label());
            self.task_state = to;
        }
    }

    /// C-15：task_state 事件 → 任务集状态（D-13 事实源取代 run_end 推断）。
    /// needs_intent 门禁帧已由客户端转译为 RunResponse.needs_intent，不经
    /// 本路径；未知状态忽略（宽容读取）。
    pub(super) fn observe_task_state(&mut self, state: &str) {
        let Some(to) = gccp::task_state_of(state) else {
            return;
        };
        self.set_task_state(to);
    }

    /// C-17：判据复核结果上屏（唯一呈现出口）。通过时给条数，未通过时给
    /// 逐项 type/expect/实际值；无 verification 字段时静默（旧引擎/无判据）。
    pub(super) fn show_verify(&mut self, r: &RunResponse) {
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
    pub(super) fn observe_run_end(&mut self, r: &RunResponse) -> bool {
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
        // N-7：暂停原话取 run_end.stop_reason（轮次账仅作量后缀）
        let brief = super::stop::stop_brief(r);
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
                brief,
                token_hint,
                TaskState::choices()
            ),
        );
        true
    }

    /// 非预算类中断 → 失败态（C-14-07）：禁止静默停留执行中。
    pub(super) fn enter_task_failure(&mut self, reason: &str) {
        self.resume_token = None;
        self.set_task_state(TaskState::Failed);
        self.add_message(
            MessageRole::System,
            format!("任务执行失败：{}。输入{}。", reason, TaskState::choices()),
        );
    }

    /// D-12：下游重启/断流 → 可续跑暂停（不是失败）。
    ///
    /// 服务端在工具边界落盘，已完成步骤不会重跑；本地若已拿到令牌直接
    /// 复用，否则「继续」改走 agent.turns 取回（见 resume_blocked_task）。
    pub(super) fn enter_task_paused(
        &mut self,
        detail: &str,
        retry_ms: u64,
        token: Option<String>,
    ) {
        if token.is_some() {
            self.resume_token = token;
        }
        let secs = retry_ms.max(200) as f64 / 1000.0;
        let why: String = detail.lines().next().unwrap_or("").chars().take(120).collect();
        self.set_task_state(TaskState::Paused);
        self.add_message(
            MessageRole::System,
            format!(
                "执行服务正在重启，本回合已暂停且未失败（完成的步骤不会重跑）。约 {:.1} 秒后输入{}。原因：{}",
                secs,
                TaskState::choices(),
                why
            ),
        );
    }

    /// D-12：消费 agent.turns 查询结果——取最近一条 paused 回合的令牌续跑。
    pub(super) fn apply_turn_state(&mut self, res: Result<serde_json::Value>) {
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
    fn handle_blocked_choice(&mut self, input: &str) -> bool {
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

    /// Submit the current input as a message.
    ///
    /// 任务流分派（同步；网络调用转入后台任务，由主循环 poll_pending 轮询）：
    ///   - Chat / Executing：普通对话；任务集执行中检测"完成"信号 → 沉淀技能
    ///   - GccpRound1/2/3：任务事实确认（GCCP）各轮用户回答
    ///   - GradConfirm：任务流程图（GRAD）确认
    pub fn submit_input(&mut self, input: &str) -> Result<()> {
        let input = input.trim().to_string();

        if input.is_empty() {
            return Ok(());
        }

        // 发送新消息时回到最新位置，确保新对话立即可见
        self.scroll_offset = 0;

        // /hiairy：随时重开首次启动向导（命令不发送给 LLM）
        if input.eq_ignore_ascii_case("/hiairy") {
            self.open_wizard();
            return Ok(());
        }

        // /model：查看或设置当前模型（命令不发送给 LLM）
        let lower = input.to_ascii_lowercase();
        if lower == "/model" || lower.starts_with("/model ") {
            self.cmd_model(&input);
            return Ok(());
        }

        // /set-key：便捷写入 secrets.env 中的模型 API Key（F2 配置面板编辑入口）
        if lower == "/set-key" || lower.starts_with("/set-key ") {
            self.cmd_set_key(&input);
            return Ok(());
        }

        // ── 本地命令（不发送给 LLM，纯前端即时响应）──
        if lower == "/help" {
            self.active_panel = ActivePanel::Help;
            return Ok(());
        }
        if lower == "/clear" {
            self.messages.clear();
            self.streaming_text.clear();
            self.stream_reasoning.clear();
            self.stream_reasoning_model.clear();
            self.stream_reasoning_start = None;
            self.add_message(
                MessageRole::System,
                "对话已清空。输入 /help 查看可用命令。".to_string(),
            );
            self.add_log("INFO", "对话已清空（/clear）".to_string());
            self.toast("对话已清空");
            return Ok(());
        }
        if lower == "/status" {
            self.cmd_status();
            return Ok(());
        }
        // ── 会话管理（0.1.20 TUI 缺口②：删除/重命名/落盘，命令与快捷键同源）──
        if lower == "/sessions" {
            let list = self.list_tabs();
            self.add_message(
                MessageRole::System,
                format!("会话列表（◂ 为当前）：\n{}\n/new 新建 · Alt+N 切换 · /rename 重命名 · /close 关闭", list),
            );
            return Ok(());
        }
        if lower == "/new" {
            self.new_session_tab();
            return Ok(());
        }
        if lower == "/close" {
            self.close_tab();
            return Ok(());
        }
        if lower == "/rename" || lower.starts_with("/rename ") {
            // lower 已确认前 7 字节为 /rename（ASCII），原样取参数保留大小写
            self.rename_tab(input[7..].trim());
            return Ok(());
        }
        if lower == "/export" || lower.starts_with("/export ") {
            // 转写导出（IS-17 / X7-01）：lower 只用于判定，路径原样取保大小写。
            self.cmd_export(input[7..].trim());
            return Ok(());
        }
        if lower == "/find" || lower.starts_with("/find ") {
            // 会话全文检索（IS-17 / X8-04）：lower 只用于判定，关键词原样取。
            self.cmd_find(input[5..].trim());
            return Ok(());
        }
        if lower == "/memory" {
            self.toggle_panel(ActivePanel::Memory);
            return Ok(());
        }
        if lower == "/skills" {
            self.cmd_skills();
            return Ok(());
        }
        if lower == "/board" {
            // 任务看板面板（F6 等价；进入即强制刷新）
            self.active_panel = ActivePanel::Board;
            self.force_hall_refresh();
            return Ok(());
        }
        if lower == "/events" {
            // 事件流面板（F7 等价；进入即强制刷新）
            self.active_panel = ActivePanel::Events;
            self.force_hall_refresh();
            return Ok(());
        }
        if lower == "/think" {
            // 思考链独立视图（0.1.18 B4，Alt+E 等价）：思考链默认不上屏、
            // 不落长期记忆，仅显式请求时在此按需查看（「命令」入口）。
            self.open_think_panel();
            return Ok(());
        }
        if lower == "/chain" || lower.starts_with("/chain ") {
            // 决策链：无参列任务；/chain <task_id> 回放该任务决策链
            self.cmd_chain(&input);
            return Ok(());
        }

        // ── 运维命令（经 gateway RPC，结果异步回填对话区）──
        if lower == "/health" {
            // 健康面板（U12 §6.12 #3）：逐依赖端到端可达性与错误聚合
            self.open_health();
            return Ok(());
        }
        if lower == "/evolution" {
            // 演化指标面板（0.1.20 W8）：think_d 上报至 monit 的六项演化指标，
            // 经 gateway 只读转发；打开即拉取一轮。
            self.open_evo();
            return Ok(());
        }
        if lower == "/selfhost" {
            // 自托管专页（0.1.21 D-1）：llm.get_stats 的端点事实与显存，
            // 打开即拉取一轮；后端断开时面板降级而不回显旧值。
            self.open_selfhost();
            return Ok(());
        }
        if lower == "/diag export" {
            // 脱敏诊断快照导出（U12 §6.13 #5）
            self.cmd_diag_export();
            return Ok(());
        }
        if lower == "/daemons" {
            self.cmd_daemons();
            return Ok(());
        }
        if lower == "/agents" {
            self.cmd_ops_call("agent.list", serde_json::json!({}));
            return Ok(());
        }
        if lower == "/tools" {
            self.cmd_ops_call("tool.list_tools", serde_json::json!({}));
            return Ok(());
        }
        if lower == "/models" {
            self.cmd_ops_call("llm.list_models", serde_json::json!({}));
            return Ok(());
        }
        if lower == "/trace" {
            self.open_trace();
            return Ok(());
        }
        if lower == "/dlogs" {
            self.open_dlogs();
            return Ok(());
        }
        if lower == "/mem" || lower.starts_with("/mem ") {
            let arg = input[4..].trim();
            if arg.is_empty() {
                self.cmd_ops_call("mem.count", serde_json::json!({}));
            } else {
                // 批次五：检索走专用通道，命中后跟随 mem.get 补正文再格式化
                // 上屏，不再把 raw JSON 直接塞进对话区。
                self.cmd_mem_search(arg);
            }
            return Ok(());
        }
        if lower.starts_with("/rpc ") {
            self.cmd_rpc(&input);
            return Ok(());
        }

        // C-14-07：暂停/失败为阻断态，先由用户三选裁决（不发给 LLM）。
        // 未命中三选的其他输入视为新指令：显式复位为执行中，不静默保留
        // 阻断态。
        if self.task_state.is_blocked() {
            if self.handle_blocked_choice(&input) {
                return Ok(());
            }
            self.set_task_state(TaskState::Executing);
            self.resume_token = None;
        }

        // IS-24：单 pending 槽——在途回合未落定时再发请求会覆盖旧 pending，
        // 旧回合的回复被静默丢弃，且新消息夹在旧回复之前造成串轮。此处统一
        // 走插入队列（busy 期间按键路径同源），空闲后由主循环逐条提交。
        if self.pending.is_some() {
            self.queue_insert_chat(&input);
            log::info!("submit_input: 在途回合未落定，输入转入插入队列");
            return Ok(());
        }

        // 记录输入历史（Alt+↑/↓ 浏览；去重，最新在后）
        self.push_history(&input);

        // 回合计时开始（结果消费时结算，回合分隔线展示 Worked for Ns）
        self.turn_started = Instant::now();
        // 0.1.18 B1：轮次自增统一前移到 submit_input（此前在 chat_round）——
        // 本轮全部记忆写入（user/assistant/task）共用同一轮号标注。
        self.turn += 1;

        // Add user message
        self.add_message(MessageRole::User, input.clone());

        // 多会话：首条用户消息派生会话标题（tab 栏展示）
        let ci = self.current_tab_index();
        if self
            .session_tabs
            .get(ci)
            .map(|t| t.title.is_empty())
            .unwrap_or(false)
        {
            if let Some(tab) = self.session_tabs.get_mut(ci) {
                tab.title = derive_session_title(&input);
            }
        }

        // 用户输入由 run 侧按会话落库（TUI 只读，不重复写入）

        if input.eq_ignore_ascii_case("exit") {
            self.add_message(MessageRole::System, "Type Ctrl+C to quit.".to_string());
            return Ok(());
        }

        // GCCP/GRAD 准备阶段显式退出：这些阶段的输入会被当成问题答案或
        // 流程图反馈消费，必须有一条不经在途请求（Ctrl+X）的本地出口。
        if matches!(
            self.flow_phase,
            FlowPhase::GccpRound(_) | FlowPhase::GccpClarify | FlowPhase::GradConfirm
        ) && gccp::is_cancel_setup(&input)
        {
            self.abort_task_setup("已取消任务集准备，回到普通对话。");
            return Ok(());
        }

        match self.flow_phase {
            FlowPhase::Chat | FlowPhase::Executing => {
                // 任务集执行中：用户宣告完成 → 自动提炼经验并沉淀为技能
                if self.flow_phase == FlowPhase::Executing && gccp::is_task_done_input(&input) {
                    self.complete_task();
                    return Ok(());
                }
                self.chat_round(&input)?;
            }
            FlowPhase::GccpRound(n) => self.gccp_round_n(n, &input)?,
            FlowPhase::GccpClarify => self.gccp_clarify_answer(&input)?,
            FlowPhase::GradConfirm => self.grad_confirm(&input)?,
        }

        Ok(())
    }

    /// 2026-08-17：任务执行期间插入对话（2.3.7）。
    ///
    /// busy 期间用户输入 Enter 提交 → 先入队（任务不打断），任务完成后
    /// 主循环逐条 pop 并以 submit_input 处理（每条等其完成，单 pending 槽
    /// 不覆盖）。用户消息与回复由 submit_input 统一回显，此处仅记录占位
    /// 提示——体验连续，不割裂。
    pub fn queue_insert_chat(&mut self, input: &str) {
        let input = input.trim().to_string();
        if input.is_empty() {
            return;
        }
        let n = self.insert_queue.len() + 1;
        self.insert_queue.push_back(input);
        self.add_message(
            MessageRole::System,
            format!("（任务执行中，已插入第 {} 条对话，任务完成后自动回复）", n),
        );
    }

    /// 推进插入对话队列一步：空闲且有排队输入时取队首提交，返回是否已提交。
    ///
    /// 提交（submit_input）会置 pending，故队列天然逐条消费而不互相覆盖；
    /// 由主循环在每轮调度收尾处调用（0.1.18 §5A.3 W4：等待泵并入统一调度，
    /// 队列推进随之归主循环，不再另起内层循环）。返回 true 时调用方应记为
    /// 输入档成帧——用户消息即时可见。
    pub fn step_insert_queue(&mut self) -> bool {
        if self.is_busy() {
            return false;
        }
        let Some(msg) = self.insert_queue.pop_front() else {
            return false;
        };
        if let Err(e) = self.submit_input(&msg) {
            log::warn!("insert queue submit failed: {}", e);
            self.add_message(MessageRole::System, format!("插入对话处理失败：{}", e));
            return false;
        }
        true
    }

    /// C-15：任务目标门禁（needs_intent）呈现——展示服务端裁决依据与缺失
    /// 槽位，随后进入 GCCP 目标确认。门禁由服务端判定，客户端不得以默认
    /// 答案绕过（r5d）；本方法不发起任何引擎/工具调用。
    fn present_needs_intent(&mut self, intent: &serde_json::Value, input: &str) {
        let message = intent
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("目标信息不完整，需先确认后再执行");
        let reason = intent
            .get("mode_reason")
            .and_then(|r| r.as_str())
            .unwrap_or("");
        let missing: Vec<String> = intent
            .get("gccp_missing")
            .and_then(|m| m.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut text = message.to_string();
        if !reason.is_empty() {
            text.push_str(&format!("（判定依据：{reason}）"));
        }
        if !missing.is_empty() {
            text.push_str(&format!("；待确认：{}", missing.join("、")));
        }
        log::info!(
            "apply_chat_result: needs_intent 门禁（missing={:?}），进入目标确认",
            missing
        );
        self.add_message(MessageRole::System, text);
        self.start_gccp(input);
    }

    /// C-17：needs_criteria 门禁呈现——任务模式缺可执行判据时，服务端拒绝
    /// 启动（零引擎/零工具调用）。此处如实给出所需判据形态与示例，并退回
    /// 对话，由用户补充后重新提交。
    pub(super) fn show_needs_crit(&mut self, nc: &serde_json::Value) {
        let msg = nc
            .get("message")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
            .unwrap_or("任务模式需要至少一条可执行的完成判据");
        let mut text = format!("{msg}。");
        let example = nc
            .get("example")
            .and_then(|e| e.get("criteria"))
            .and_then(|c| c.as_array());
        if let Some(items) = example {
            let shown: Vec<String> = items.iter().take(2).map(|v| v.to_string()).collect();
            if !shown.is_empty() {
                text.push_str(&format!("判据示例：{}。", shown.join("、")));
            }
        }
        if self.task_mode {
            text.push_str("请提出修改意见，在流程图中补充可验证的验收判据后重新确认。");
            log::info!("needs_criteria 门禁：停留流程图确认阶段，等待修订判据");
            self.set_flow_phase(FlowPhase::GradConfirm);
        } else {
            text.push_str("请说明期望的文件、命令或服务状态后重新提交。");
            log::info!("needs_criteria 门禁：退回对话补充判据");
            self.set_flow_phase(FlowPhase::Chat);
        }
        self.add_message(MessageRole::System, text);
    }

    /// 普通对话轮次：发送增强 prompt，并按 LLM 判定的模式切换任务流。
    ///
    /// 普通对话（未连接时先检查；已连接走流式 SSE 增量渲染，Claude 风格）。
    /// 任务执行轮（flow_phase == Executing）走 agent 编排路径（非流式）。
    pub(super) fn chat_round(&mut self, input: &str) -> Result<()> {
        // §6.12 #5：记录请求发起时刻 LLM 后端的真实可达性。落定时若请求
        // 仍成功且后端当时不可达，说明回复经降级路径完成。
        self.fallback = self.health.is_down("llm");
        // 构造增强 prompt：系统指令（LLM 判定任务集）+ 技能 + 记忆 + 项目上下文
        let prompt = self.build_context_prompt(input);
        // 完整对话历史（OpenAI messages 数组，末条为增强 prompt）：
        // 0.1.18 B1 门控注入——普通对话轮仅在输入含指代信号时携带最近一轮
        // 历史，否则只送本轮增强 prompt（修复上下文串轮）。
        let history = self.build_history_messages(&prompt, input, HistoryPolicy::Gated);

        if !self.connected {
            self.dispatch_with_agent(
                PendingKind::ChatRound {
                    input: input.to_string(),
                },
                &prompt,
                None,
                history,
                None,
            );
            return Ok(());
        }

        // 普通对话走流式：SSE 增量渲染（Claude 风格）；任务执行轮保持编排链路
        let messages =
            history.unwrap_or_else(|| serde_json::json!([{ "role": "user", "content": prompt }]));
        self.start_stream_pending(
            PendingKind::StreamRound {
                input: input.to_string(),
            },
            Some(messages),
            None,
        );
        Ok(())
    }

    /// 流式尾段落定（0.1.9 M5 W1 提取共用）：事件流结束后把瞬态渲染态
    /// 落为正式消息——工具状态行 → ToolCall 消息、思考链 → 仅存内存副本
    /// （0.1.18 B4：不再落 System 消息上屏、不再随记录落盘）、打字机占位清理。
    /// 返回本轮流式错误（None = 正常；error 事件经 poll 已写入 stream_error）。
    pub(super) fn settle_stream_tail(&mut self) -> Option<String> {
        // 流式工具状态行 → 落为正式消息（先于最终回答；工具事件仅此一处可见）
        for line in std::mem::take(&mut self.stream_tool_events) {
            self.add_message(MessageRole::ToolCall, line);
        }
        // B3（V3.2）：流式期间剥出的控制面协议文本入 F3 诊断通道——用户面
        // 零协议渲染，但判定过程可审计（诊断视图可读协议段）。
        if !self.stream_sanitizer.protocol_buf.is_empty() {
            let proto = std::mem::take(&mut self.stream_sanitizer.protocol_buf);
            self.add_log("INFO", format!("流式协议段已剥离: {proto}"));
        }
        // 思考链（reasoning_content）：0.1.18 B4 起默认不上屏、不落长期记忆。
        // 仅保留内存副本供思考链独立视图（Alt+E）按需取用，能力不丢失。
        if !self.stream_reasoning.is_empty() {
            self.last_reasoning = Some(std::mem::take(&mut self.stream_reasoning));
        }
        self.stream_reasoning_model.clear();
        self.stream_reasoning_start = None;
        // 流式结束：已渲染的 streaming_text 是流式占位，仅清理（防双写）
        self.streaming_text.clear();
        self.stream_error.take()
    }

    /// 应用流式对话轮的最终结果（流式结束后按普通对话相同逻辑处理）。
    pub(super) fn apply_stream_result(&mut self, input: String, res: Result<RunResponse>) {
        // 0.1.8：本轮收到 gateway 错误帧（llm_d 失败/不可达）→ 把 Ok(空)
        // 转为 Err，复用 apply_chat_result 的失败呈现路径（System 一行摘要
        // + 日志详情），原始 JSON 错误信封永不上屏。
        let stream_err = self.settle_stream_tail();
        let res = match (stream_err, res) {
            // 预算暂停也会带错误帧：终态为 paused 时以续跑态为准，错误
            // 文案只入日志，不能覆盖成失败卡片。
            (Some(msg), Ok(r)) if r.status.as_deref() == Some("paused") => {
                log::info!("流式错误帧归入暂停态：{}", msg);
                Ok(r)
            }
            (Some(msg), Ok(_)) => Err(anyhow::anyhow!("{}", msg)),
            (_, other) => other,
        };
        // 复用普通对话的结果应用逻辑（模式判定/技能/记忆/GCCP 入口）
        self.apply_chat_result(input, res);
    }

    /// 应用普通对话轮的 LLM 结果（按 LLM 判定的模式切换任务流）。
    pub(super) fn apply_chat_result(&mut self, input: String, res: Result<RunResponse>) {
        // §6.12 #5：降级标记只消费一次；GCCP 早退分支也不会残留到下一轮。
        let fallback = std::mem::take(&mut self.fallback);
        match res {
            Ok(response) => {
                // GCCP 两段式交互第一段（P-A）：think.process 判定输入需要
                // 澄清并挂起，回传问题集（gccp_need_interaction=1）。进入目标
                // 澄清轮：暂存问题集与原始请求，展示问题引导作答；不按普通
                // 回复处理（无 Agent 消息/记忆写入/模式判定——本轮无实质结果）。
                if response.gccp_need_interaction && !response.gccp_questions.is_empty() {
                    let qcount = response.gccp_questions.len();
                    log::info!("apply_chat_result: GCCP 交互轮（{} 个澄清问题）", qcount);
                    // 重发时保持与第一段一致的 prompt/history（同一任务上下文，
                    // 引擎据此完成目标确认；此处重新构建，两轮间隔内记忆/技能
                    // 状态稳定，产出等价上下文）。
                    let prompt = self.build_context_prompt(&input);
                    let history = self.build_history_messages(&prompt, &input, HistoryPolicy::Full);
                    self.gccp_pending = Some(GccpPending {
                        raw_input: input.clone(),
                        prompt,
                        history,
                        questions: response.gccp_questions,
                        answers: Default::default(),
                    });
                    self.set_flow_phase(FlowPhase::GccpClarify);
                    self.add_message(
                        MessageRole::System,
                        format!(
                            "需要回答 {} 个澄清问题后继续（逐行作答，输入「跳过」放弃本轮问答）",
                            qcount
                        ),
                    );
                    return;
                }

                // C-15：needs_intent 门禁（服务端裁决，零引擎/零工具调用）→
                // 进入目标确认（GCCP），不得以默认值直接执行（r5d）。
                if let Some(intent) = response.needs_intent.clone() {
                    self.present_needs_intent(&intent, &input);
                    return;
                }

                // C-17：needs_criteria 门禁（显式 task 但无可执行判据，零引擎/
                // 零工具调用）→ 呈现判据要求并退回对话，不得无证据执行。
                if let Some(nc) = response.needs_criteria.clone() {
                    self.show_needs_crit(&nc);
                    return;
                }

                self.acc_tokens(&response);
                if let Some(c) = response.cost_usd {
                    self.cost += c;
                }

                // C-14-07：预算暂停是终态而非普通回复——不再做正文净化、
                // 模式判定与记忆落盘，直接进入暂停三选（含失败步骤可查）。
                if self.observe_run_end(&response) {
                    return;
                }

                // B3：结构化净化——模式判定保留（协议判定能力不回归），前导
                // 元话语/标记/未识别残留全部剥离进 protocol，正文零协议污染。
                let sanitized = sanitize_reply(&response.response);
                let mode = sanitized.mode;
                let cleaned = sanitized.body;
                if !sanitized.protocol.is_empty() {
                    self.add_log("INFO", format!("协议段已剥离: {}", sanitized.protocol));
                }

                // 双思考轨迹（GCCP+GRAD）→ 折叠为一行计划摘要，先于工具轨迹展示。
                // 乔布斯式克制：完整 DAG（节点目标/依赖/成本）不下屏，仅给
                // 「N 节点计划 + 首目标」提示，细节见 F3 日志。
                if let Some(th) = &response.thinking {
                    if let Some(summary) = format_thinking_summary(th) {
                        self.add_message(MessageRole::System, summary);
                    }
                }

                // Agent 工具调用轨迹 → 展示为「工具调用/结果」消息（先于最终回答）
                // 乔布斯式克制：大任务集一次可能 10+ 次工具调用，全部上屏会淹没对话，
                // 仅展示前 MAX_VISIBLE_TOOL_TRACES 条，其余折叠为一行摘要（全量见 F3 日志）。
                // 过程化（2026-08-17）：只展示动作名与成败，不暴露参数与结果内容。
                if let Some(trace) = &response.tool_trace {
                    // 批次五：全量轨迹存量，/trace 面板按需查看参数与结果
                    // 明细；对话区仍维持下面的克制展示策略。
                    self.last_tool_trace = trace.clone();
                    const MAX_VISIBLE_TOOL_TRACES: usize = 4;
                    let total = trace.len();
                    let show = total.min(MAX_VISIBLE_TOOL_TRACES);
                    for t in trace.iter().take(show) {
                        let ok = t.ok.unwrap_or(0) != 0;
                        // D-11：以真实 tool_id + 参数摘要上屏（未登记工具
                        // 由 toolcat 标注后照常显示，不做白名单隐藏）。
                        self.add_message(
                            MessageRole::ToolCall,
                            crate::app::toolcat::event_line(&t.tool, &t.arguments, ok),
                        );
                        // 结果正文入对话历史（0.1.20 TUI 缺口③）：此前成功结果
                        // 整体丢弃、失败只留 120 字符——用户回看对话时工具做了
                        // 什么"看不见"，正是社区反馈"Agent 调用工具总是出错却
                        // 不知错在哪"的直接来源。克制度由既有机制保证：
                        // add_message_at 的 64KiB 预算折叠 + 渲染层单行预览，
                        // 展开走 /trace 面板与折叠尾提示。
                        if !t.result.trim().is_empty() {
                            self.add_message(MessageRole::ToolResult, t.result.clone());
                        }
                    }
                    if total > show {
                        self.add_message(
                            MessageRole::System,
                            format!(
                                "… 另有 {} 次工具调用已折叠（共 {} 次，全量见 F3 日志）",
                                total - show,
                                total
                            ),
                        );
                    }
                }

                // 空回复占位（2026-08-17）：模型未产生文本回复（thinking 模型
                // 可能只输出 reasoning_content，或 provider 异常）时给出明确提示，
                // 避免对话中出现"空返回"却无任何说明。
                if cleaned.trim().is_empty() {
                    self.add_message(
                        MessageRole::Agent,
                        "（未产生回复：模型可能仅生成了思考内容，请重试）".to_string(),
                    );
                } else {
                    // §6.12 #5：降级路径完成的回复附角标（记忆只存正文，
                    // 角标是瞬时呈现态，不得污染长期记忆）。
                    let body = if fallback {
                        format!("{}\n\n· via fallback", cleaned)
                    } else {
                        cleaned.clone()
                    };
                    self.add_message(MessageRole::Agent, body);
                    // 助手回复由 run 侧按会话落库并剥离思考链；空回复不入库。
                }

                // C-17：判据复核结果上屏（通过给条数，未通过给逐项差异）。
                self.show_verify(&response);
                // C-15：阶段切换以服务端 run_start.mode 为唯一事实源；正文
                // [MODE:*] 标记降级为提示（D-13），只记日志不驱动阶段。
                if mode != ModeMarker::Chat {
                    log::info!("apply_chat_result: 正文模式标记（提示，不驱动阶段）: {:?}", mode);
                }
                // C-15：任务身份/裁决依据/规划降级只入日志（对话区克制展示；
                // 降级提示已由工具通道 plan_unavailable 行呈现）
                if response.task_id.is_some() || response.plan_unavailable.is_some() {
                    log::info!(
                        "apply_chat_result: task={:?} plan={:?} mode_reason={:?} plan_unavailable={:?}",
                        response.task_id,
                        response.plan_id,
                        response.mode_reason,
                        response.plan_unavailable
                    );
                }
                match response.mode.as_deref() {
                    Some("task") => {
                        log::info!("apply_chat_result: 服务端裁决 task，进入执行");
                        self.task_mode = true;
                        self.set_flow_phase(FlowPhase::Executing);
                    }
                    Some("chat") => {
                        self.task_mode = false;
                        self.set_flow_phase(FlowPhase::Chat);
                    }
                    _ => {
                        // 旧引擎/非统一入口无裁决字段：阶段保持不变
                        log::debug!(
                            "apply_chat_result: 无服务端模式裁决，阶段保持 {:?}",
                            self.flow_phase
                        );
                    }
                }

                // C-17：完成只认证据——判据复核通过或服务端 task_state=completed；
                // 正文 [TASK:DONE] 与「本轮 rc=0」都不再单独构成完成。
                let verified = response
                    .verification
                    .as_ref()
                    .and_then(|v| v.get("ok"))
                    .and_then(|x| x.as_bool())
                    == Some(true);
                if self.flow_phase == FlowPhase::Executing
                    && (verified || self.task_state == TaskState::Completed)
                {
                    self.complete_task();
                }
            }
            Err(e) => {
                // D-12：下游重启窗口不是失败——不弹失败卡，直接可续跑暂停。
                if let Some(u) = e.downcast_ref::<crate::client::Unavailable>() {
                    let detail = u.detail.clone();
                    let retry = u.retry_ms;
                    let token = u.token.clone();
                    self.enter_task_paused(&detail, retry, token);
                    return;
                }
                // §6.12 #4：可行动错误卡片——人话成因 + 修复命令 + 原始错误折叠，
                // 裸错误串不再原样直达用户面。
                self.fail_card(&e);
                // C-14-07：任务上下文中的非零终态必须落到 Failed 并给出
                // 三选，禁止界面静默停留在「执行中」。
                if self.task_mode || self.flow_phase == FlowPhase::Executing {
                    let why: String = e
                        .to_string()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect();
                    self.enter_task_failure(&why);
                }
            }
        }
    }
}

/// D-12：从 agent.turns 应答中取最近一条 paused 回合的续跑令牌。
///
/// 纯函数（不读 App 状态），便于直测；令牌缺失或为空都按「不可续跑」处理，
/// 由调用方给出重新下发的提示。
pub(super) fn paused_token(value: &serde_json::Value) -> Option<String> {
    value
        .get("turns")?
        .as_array()?
        .iter()
        .find(|t| t.get("state").and_then(|s| s.as_str()) == Some("paused"))?
        .get("resume_token")?
        .as_str()
        .map(str::to_string)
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
    use super::{paused_token, verify_brief};
    use serde_json::json;

    #[test]
    fn paused_token_picks_first_paused_turn() {
        let v = json!({"count": 3, "turns": [
            {"turn_id": "a", "state": "running", "resume_token": "run"},
            {"turn_id": "b", "state": "paused", "resume_token": "tok-1"},
            {"turn_id": "c", "state": "paused", "resume_token": "tok-2"},
        ]});
        assert_eq!(paused_token(&v).as_deref(), Some("tok-1"));
    }

    #[test]
    fn paused_token_ignores_legacy_token_key() {
        // 契约锁定：daemon 的 agent.turns 只写 resume_token；
        // 旧键 token 不再是有效令牌来源，防止键名回归。
        let v = json!({"turns": [
            {"turn_id": "b", "state": "paused", "token": "tok-1"},
        ]});
        assert_eq!(paused_token(&v), None);
    }

    #[test]
    fn paused_token_ignores_missing_or_empty() {
        assert_eq!(paused_token(&json!({"turns": []})), None);
        assert_eq!(
            paused_token(&json!({"turns": [{"state": "running", "resume_token": "x"}]})),
            None
        );
        assert_eq!(
            paused_token(&json!({"turns": [{"state": "paused"}]})),
            None
        );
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
