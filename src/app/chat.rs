// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 对话回合：普通对话发起、流式尾段落定、结果应用（O-106 拆分自 task.rs，
// 行为不变；任务状态机与提交入口仍留在 task.rs）。

use super::context::HistoryPolicy;
use super::lane::TurnArgs;
use super::*;

impl App {
    /// 普通对话轮次：发送增强 prompt，并按 LLM 判定的模式切换任务流。
    ///
    /// 事件管道不依赖网关连接态，普通对话一律走流式增量渲染（Claude 风格）；
    /// 任务执行轮（flow_phase == Executing）另走 agent 编排参数。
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

        // 普通对话走流式：增量渲染（Claude 风格）；任务执行轮保持编排链路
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

    /// 显式任务回合：/task 入口下发 mode=task，服务端据此强制进入任务集
    /// 门禁（GCCP/GRAD），不依赖正文模式标记或启发式规则误判。
    pub(super) fn task_round(&mut self, input: &str) -> Result<()> {
        self.fallback = self.health.is_down("llm");
        let prompt = self.build_context_prompt(input);
        let history = self.build_history_messages(&prompt, input, HistoryPolicy::Full);
        let messages =
            history.unwrap_or_else(|| serde_json::json!([{ "role": "user", "content": prompt }]));
        self.start_turn(
            PendingKind::StreamRound {
                input: input.to_string(),
            },
            input,
            TurnArgs {
                messages: Some(messages),
                mode: Some("task"),
                ..TurnArgs::default()
            },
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
            // 门禁（needs_intent/needs_criteria）同样是停等收口：确认信息
            // 已在结果里，错误帧文案只入日志，不能覆盖成失败卡片。
            (Some(msg), Ok(r))
                if r.needs_intent.is_some()
                    || r.needs_criteria.is_some()
                    || r.gccp_need_interaction =>
            {
                log::info!("流式错误帧归入门禁态：{}", msg);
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
                    // §6.12 #5：降级路径完成的回复附角标（瞬时呈现态）。
                    let body = if fallback {
                        format!("{}\n\n· via fallback", cleaned)
                    } else {
                        cleaned.clone()
                    };
                    self.add_message(MessageRole::Agent, body);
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
