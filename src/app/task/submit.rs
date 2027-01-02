// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::super::*;

impl App {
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
    pub(in crate::app) fn present_needs_intent(&mut self, intent: &serde_json::Value, input: &str) {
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
    pub(in crate::app) fn show_needs_crit(&mut self, nc: &serde_json::Value) {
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

pub(in crate::app) const TASK_USAGE: &str =
    "用法：/task <任务目标>（显式进入任务集，先完成 GCCP/GRAD 确认）";

/// 解析显式任务命令：None = 非 /task；Err = 用法提示；Ok = 目标文本。
pub(in crate::app) fn parse_task_cmd(input: &str) -> Option<Result<String, &'static str>> {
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
