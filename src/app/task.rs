// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 任务提交与状态机：输入分发、阻断态三选、终态落盘。
// （普通对话回合与结果应用已拆至 chat.rs，见 O-106。）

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
    /// 人工中止（Ctrl+X）与自然完成/复位都会经过此处，状态迁移是任务
    /// 控制问题排查的关键节点；暂停不经此处，只由 `task_state` 事件驱动。
    pub(super) fn set_task_control(&mut self, to: TaskControl) {
        let from = self.task_control;
        if from != to {
            log::info!("task_control: {:?} -> {:?}（{}）", from, to, to.label());
            self.task_control = to;
        }
    }

    /// 任务集状态迁移（C-14-07）唯一入口：记录迁移轨迹，供事故复盘对账。
    /// D-13：唯一事实源在服务端（协议 task_state 事件与 agent.turns 台账），
    /// 本地不再落第二事实源文件。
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
    pub(super) fn enter_task_failure(&mut self, reason: &str) {
        self.resume_token = None;
        self.set_task_state(TaskState::Failed);
        self.add_message(
            MessageRole::System,
            format!("任务执行失败：{}。输入{}。", reason, TaskState::choices()),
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
        let raw_input = input.trim().to_string();
        let mut input = raw_input.clone();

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

        // /theme：查看或切换主题档位（命令不发送给 LLM）
        if lower == "/theme" || lower.starts_with("/theme ") {
            self.cmd_theme(&input);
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
            let list = self.session_view().render_list();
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
        if lower == "/export" {
            // 会话线性文本导出（X7-01a）：读屏与管道消费的纯文本快照
            self.cmd_export();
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

        // /task：显式进入任务集（D-13 下服务端不再靠正文标记判型，客户端必须
        // 有明确的模式声明入口；声明经 event opts.mode=task 透传到服务端）。
        let mut force_task = false;
        if let Some(parsed) = parse_task_cmd(&input) {
            match parsed {
                Err(usage) => {
                    self.add_message(MessageRole::System, usage.to_string());
                    return Ok(());
                }
                Ok(goal) => {
                    input = goal;
                    force_task = true;
                }
            }
        }

        // C-14-07：暂停/失败为阻断态，先由用户三选裁决（不发给 LLM）。
        // 未命中三选的其他输入视为新指令：显式复位为执行中，不静默保留
        // 阻断态。显式 /task 视为新任务，不复用旧任务的续跑/失败选择。
        if self.task_state.is_blocked() {
            if !force_task && self.handle_blocked_choice(&input) {
                return Ok(());
            }
            self.set_task_state(TaskState::Executing);
            self.resume_token = None;
        }

        // 任务集准备阶段（GCCP/GRAD）允许用户显式退出：否则五问/确认会
        // 吞掉后续所有输入，普通对话无法继续。取消指令不进入问题流程。
        if !force_task
            && gccp::is_cancel_setup(&input)
            && matches!(
                self.flow_phase,
                FlowPhase::GccpRound(_) | FlowPhase::GccpClarify | FlowPhase::GradConfirm
            )
        {
            self.abort_task_setup("已取消任务准备，回到普通对话。");
            return Ok(());
        }

        // IS-24：单 pending 槽——在途回合未落定时再发请求会覆盖旧 pending，
        // 旧回合的回复被静默丢弃，且新消息夹在旧回复之前造成串轮。此处统一
        // 走插入队列（busy 期间按键路径同源），空闲后由主循环逐条提交。
        if self.pending.is_some() {
            self.queue_insert_chat(&raw_input);
            log::info!("submit_input: 在途回合未落定，输入转入插入队列");
            return Ok(());
        }

        if force_task {
            self.resume_token = None;
            self.gccp_pending = None;
            self.task_mode = false;
            self.set_flow_phase(FlowPhase::Chat);
        }

        // 记录输入历史（Alt+↑/↓ 浏览；去重，最新在后）
        self.push_history(&raw_input);

        // 回合计时开始（结果消费时结算，回合分隔线展示 Worked for Ns）
        self.turn_started = Instant::now();
        // 0.1.18 B1：轮次自增（会话标识与命令台账用；记忆写入已归运行侧）
        self.turn += 1;

        // Add user message
        self.add_message(MessageRole::User, input.clone());

        // 多会话：首条用户消息派生会话标题（tab 栏展示）
        self.seed_tab_title(&input);

        if !force_task && input.eq_ignore_ascii_case("exit") {
            self.add_message(MessageRole::System, "Type Ctrl+C to quit.".to_string());
            return Ok(());
        }

        if force_task {
            self.task_round(&input)?;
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
    pub(super) fn present_needs_intent(&mut self, intent: &serde_json::Value, input: &str) {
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
            // 任务模式的判据门禁：停在流程图确认阶段，用户可输入修改意见
            // 补充判据后重新确认，不退回对话（否则重提会再触发目标门禁）。
            text.push_str("请基于任务流程图补充可验证的验收标准（输入修改意见），再重新确认。");
            log::info!("apply_chat_result: needs_criteria 门禁，保持流程图确认阶段");
            self.add_message(MessageRole::System, text);
            self.set_flow_phase(FlowPhase::GradConfirm);
            return;
        }
        text.push_str("请说明期望的文件、命令或服务状态后重新提交。");
        log::info!("apply_chat_result: needs_criteria 门禁，退回对话补充判据");
        self.set_flow_phase(FlowPhase::Chat);
        self.add_message(MessageRole::System, text);
    }
}

pub(super) const TASK_USAGE: &str =
    "用法：/task <任务目标>（显式进入任务集，先完成 GCCP/GRAD 确认）";

/// 解析显式任务命令：None = 非 /task；Err = 用法提示；Ok = 目标文本。
pub(super) fn parse_task_cmd(input: &str) -> Option<Result<String, &'static str>> {
    let prefix = input.get(..5)?;

    if !prefix.eq_ignore_ascii_case("/task") {
        return None;
    }
    let rest = &input[5..];
    if rest.is_empty() {
        return Some(Err(TASK_USAGE));
    }
    if !rest.chars().next().is_some_and(|c| c.is_whitespace()) {
        return None;
    }
    let goal = rest.trim();
    if goal.is_empty() {
        Some(Err(TASK_USAGE))
    } else {
        Some(Ok(goal.to_string()))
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
