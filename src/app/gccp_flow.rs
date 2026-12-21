// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// GCCP 任务事实确认与 GRAD 双思考：澄清、计划、确认、收尾与技能沉淀。

use super::*;

impl App {
    /// 大任务集启动：进入任务事实确认（GCCP），提出第 1 问。
    pub(super) fn start_gccp(&mut self, goal: &str) {
        self.task_mode = true;
        self.gccp.reset();
        self.gccp.goal = goal.to_string();
        self.set_flow_phase(FlowPhase::GccpRound(1));
        log::info!("start_gccp: 任务事实确认启动（goal={}）", goal);
        self.add_message(
            MessageRole::System,
            "检测到大任务集，进入「任务事实确认」（GCCP）阶段（共 5 问，逐一询问，每问之间我会先思考再提问）。".to_string(),
        );
        self.ask_gccp_round(1);
    }

    /// 退出任务集准备阶段（GCCP/GRAD）回到普通对话。
    ///
    /// 不依赖 Ctrl+X 中止在途请求：准备阶段可能根本没有挂起请求（例如
    /// 提问失败或用户被门禁带入五问），必须有纯本地出口避免被困住。
    pub(super) fn abort_task_setup(&mut self, note: &str) {
        self.gccp_pending = None;
        self.gccp.reset();
        self.task_mode = false;
        self.resume_token = None;
        self.set_task_state(TaskState::Executing);
        self.set_task_control(TaskControl::Running);
        self.set_flow_phase(FlowPhase::Chat);
        self.add_message(MessageRole::System, note.to_string());
        self.add_log("INFO", format!("退出任务集准备阶段：{}", note));
    }

    /// GCCP 两段式交互第二段（P-A）：处理目标澄清轮的用户作答，携带
    /// gccp_answers 重发同一 prompt 完成澄清闭环。
    ///
    /// 输入语义：
    ///   - 「跳过」/「skip」：放弃本轮问答，以空答案（{}）重发——引擎
    ///     走降级确认继续（不与第一段无答案重发混淆，避免无限交互循环）；
    ///   - 普通输入：逐行对应未回答的问题（支持 "1: xxx" 序号前缀），
    ///     收集为 {"<question_id>":"<answer>",...} 答案 JSON。
    pub(super) fn gccp_clarify_answer(&mut self, input: &str) -> Result<()> {
        let Some(pending) = self.gccp_pending.take() else {
            self.set_flow_phase(FlowPhase::Chat);
            return Ok(());
        };
        let t = input.trim();
        let answers_json = if t.eq_ignore_ascii_case("跳过") || t.eq_ignore_ascii_case("skip") {
            log::info!("gccp_clarify_answer: 用户放弃问答，以空答案重发（引擎降级确认）");
            "{}".to_string()
        } else {
            let mut answers: std::collections::BTreeMap<String, serde_json::Value> =
                pending.answers.clone();
            let lines: Vec<String> = gccp::parse_answers(t)
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .collect();
            let unanswered: Vec<&GccpQuestion> = pending
                .questions
                .iter()
                .filter(|q| !answers.contains_key(&q.id))
                .collect();
            for (i, q) in unanswered.iter().enumerate() {
                if let Some(a) = lines.get(i) {
                    answers.insert(q.id.clone(), serde_json::Value::String(a.clone()));
                }
            }
            serde_json::to_string(&answers).unwrap_or_else(|_| "{}".to_string())
        };
        self.add_message(
            MessageRole::System,
            "已收到目标澄清答案，继续处理…".to_string(),
        );
        // 重发同一请求（第二段）：原始用户输入作为 ChatRound.input（保持
        // 记忆/模式判定语义），增强 prompt + 历史保持一致，答案透传 gateway。
        self.dispatch_with_agent(
            PendingKind::ChatRound {
                input: pending.raw_input,
            },
            &pending.prompt,
            None,
            pending.history,
            Some(answers_json),
        );
        Ok(())
    }

    /// 向 LLM 请求生成指定轮次的问题并展示（round = 1..=5，每轮只问 1 个问题）。
    pub(super) fn ask_gccp_round(&mut self, round: u8) {
        if !(1..=5).contains(&round) {
            return;
        }
        let prompt = gccp::build_qn_prompt(&self.gccp, round);

        // 本轮问题生成后，进入对应作答阶段
        self.set_flow_phase(FlowPhase::GccpRound(round));

        self.dispatch(PendingKind::AskGccp { round }, &prompt);
    }

    /// 应用 GCCP 提问轮的 LLM 结果：解析问题并提示用户作答。
    pub(super) fn apply_ask_gccp(&mut self, round: u8, res: Result<RunResponse>) {
        match res {
            Ok(r) => {
                self.acc_tokens(&r);
                // 只把本轮问题写入对应槽位：弱模型可能重复输出 Q1，
                // 不能让后轮输出覆盖已确认的早期问题；编号不匹配时回落到本轮。
                let parsed = gccp::parse_questions(&r.response);
                let q = parsed
                    .iter()
                    .find(|(n, _)| *n == u32::from(round))
                    .or_else(|| parsed.first())
                    .map(|(_, s)| s.clone());
                if let Some(q) = q {
                    match round {
                        1 => self.gccp.q1 = q,
                        2 => self.gccp.q2 = q,
                        3 => self.gccp.q3 = q,
                        4 => self.gccp.q4 = q,
                        _ => self.gccp.q5 = q,
                    }
                }
                self.add_message(MessageRole::Agent, r.response.clone());
                self.add_message(
                    MessageRole::System,
                    format!("请输入第 {} 问的回答：", round),
                );
            }
            Err(e) => {
                // 提问失败不能把用户永久留在 GccpRound：该阶段的后续输入
                // 全被当成问题答案消费，普通对话无法继续。退回对话并如实说明。
                log::warn!("apply_ask_gccp: round={} 提问失败，退出任务集：{}", round, e);
                self.abort_task_setup(&format!(
                    "GCCP 提问失败：{}。已退出任务集并回到普通对话，可重新发送你的需求。",
                    e
                ));
            }
        }
    }

    /// GCCP 第 N 轮：用户回答第 N 问 → LLM 思考 → 提出下一问；第 5 问回答后生成 GRAD。
    pub(super) fn gccp_round_n(&mut self, round: u8, input: &str) -> Result<()> {
        let ans = gccp::parse_answers(input);
        if ans.is_empty() {
            self.add_message(
                MessageRole::System,
                "回答不能为空，请重新输入。".to_string(),
            );
            return Ok(());
        }
        let answer = ans.first().cloned().unwrap_or_default();
        match round {
            1 => self.gccp.a1 = answer,
            2 => self.gccp.a2 = answer,
            3 => self.gccp.a3 = answer,
            4 => self.gccp.a4 = answer,
            _ => self.gccp.a5 = answer,
        }

        if round >= 5 {
            // 五问齐备 → 生成 GRAD 任务流程图
            self.set_flow_phase(FlowPhase::GradConfirm);
            log::info!("gccp_round_n: 五问齐备，生成 GRAD 任务流程图");
            let prompt = gccp::build_grad_prompt(&self.gccp);
            self.dispatch(PendingKind::GradPlan, &prompt);
        } else {
            // LLM 基于回答思考后提出下一个问题（逐一询问）
            self.ask_gccp_round(round + 1);
        }
        Ok(())
    }

    /// 应用 GRAD 流程图生成结果（五问齐备后）。
    pub(super) fn apply_grad_plan(&mut self, res: Result<RunResponse>) {
        match res {
            Ok(r) => {
                self.acc_tokens(&r);
                let plan = r.response.trim().to_string();
                if plan.is_empty() {
                    self.gccp.grad_plan.clear();
                    self.gccp.dag = None;
                    self.gccp.criteria = None;
                    self.gccp.init_node_states();
                    self.add_message(
                        MessageRole::System,
                        "GRAD 生成失败：模型未返回流程图，请输入修改意见或输入「确认」重试。"
                            .to_string(),
                    );
                    log::warn!("apply_grad_plan: 空响应，保留 GradConfirm 等待重试");
                    return;
                }
                self.gccp.grad_plan = plan;
                // 结构化 DAG 依赖图：解析 [DAG] 块（失败降级为纯文本流程图，不影响流程）
                if let Some(dag) = gccp::parse_dag(&r.response) {
                    self.gccp.dag = Some(dag);
                } else {
                    self.gccp.dag = None;
                }
                // 结构化判据：解析 [CRITERIA] 块，随执行轮 success_criteria
                // 透传；无有效条目为 None，由服务端判据门禁拒绝进入执行
                self.gccp.criteria = gccp::parse_criteria(&r.response);
                // 节点状态数组随 DAG 就绪（mark_all_running/done 才有载体，
                // 2.3.9 层级可视化：Executing 阶段逐节点着色）
                self.gccp.init_node_states();
                self.add_message(MessageRole::Agent, r.response.clone());
                self.add_message(
                    MessageRole::System,
                    "请确认「任务流程图」（GRAD）：输入「确认」开始执行，或输入修改意见。"
                        .to_string(),
                );
                log::info!(
                    "apply_grad_plan: GRAD 已生成（grad_plan_len={}，dag={}，criteria={}）",
                    self.gccp.grad_plan.len(),
                    self.gccp.dag.as_ref().map(|d| d.node_count()).unwrap_or(0),
                    self.gccp.criteria.is_some()
                );
                if self.gccp.criteria.is_none() {
                    self.add_message(
                        MessageRole::System,
                        "流程图未包含可自动验证的完成判据；确认执行时将被判据门禁拒绝，\
                         请先输入修改意见补充可验证的验收标准（文件/命令/服务/接口）。"
                            .to_string(),
                    );
                }
            }
            Err(e) => {
                self.add_message(MessageRole::System, format!("GRAD 生成失败：{}", e));
            }
        }
    }

    /// GRAD：确认流程图后开始执行；否则按反馈修订流程图。
    pub(super) fn grad_confirm(&mut self, input: &str) -> Result<()> {
        if gccp::is_confirm(input) {
            // 失败守卫：流程图尚未生成（生成轮失败/尚未返回）时「确认」
            // 不得以空 plan 进入执行——重新发起流程图生成本轮。
            if self.gccp.grad_plan.trim().is_empty() {
                self.add_message(
                    MessageRole::System,
                    "任务流程图尚未生成，正在重新生成…".to_string(),
                );
                let prompt = gccp::build_grad_prompt(&self.gccp);
                self.dispatch(PendingKind::GradPlan, &prompt);
                return Ok(());
            }
            self.set_flow_phase(FlowPhase::Executing);
            log::info!("grad_confirm: 流程图已确认，开始执行任务集");
            self.add_message(
                MessageRole::System,
                "任务流程图已确认，开始执行任务集。".to_string(),
            );
            // 节点进入执行中（P2-C：Executing 阶段 DAG 持续渲染）
            self.gccp.mark_all_running();

            // C-15：执行轮走统一任务编排入口 task.submit_stream（与 CLI 同源）。
            // goal 只送原始目标 + 已确认事实，不拼 GRAD 全文——计划由服务端
            // think_d 统一生成并注入 system，避免执行 prompt 污染规划节点；
            // 结构化判据经 success_criteria 下发，由服务端判据门禁与
            // verifier 复核（客户端不携带无判据的执行请求）。
            let prompt = gccp::build_task_goal(&self.gccp);
            let criteria = self.gccp.criteria.clone();
            let history = None;
            self.start_run_stream_pending(
                PendingKind::GradConfirm { confirmed: true },
                &prompt,
                history,
                None,
                criteria.as_deref(),
            );
        } else {
            // 用户反馈 → LLM 修订流程图（修订轮不走 agent 编排，保持对话式修订）
            let prompt = format!(
                "用户对任务流程图（GRAD）的反馈：{}\n请基于反馈修订流程图，以 [GRAD] 开头，\
                 包含任务目标、执行步骤与验收标准；同时给出更新后的 [DAG] 与 \
                 [CRITERIA] 结构化块（格式与首次生成一致）。",
                input
            );
            self.dispatch(PendingKind::GradConfirm { confirmed: false }, &prompt);
        }
        Ok(())
    }

    /// 应用 GRAD 确认/修订轮的 LLM 结果。
    pub(super) fn apply_grad_confirm(&mut self, confirmed: bool, res: Result<RunResponse>) {
        // 0.1.9 M5 W1：执行轮（confirmed=true）已切 agent.run_stream 事件流，
        // 先落定流式尾段（工具行/思考链/打字机占位）；error 事件 → Err 呈现
        let stream_err = if confirmed {
            self.settle_stream_tail()
        } else {
            None
        };
        let res = match (stream_err, res) {
            // 预算暂停带错误帧：以 paused 终态为准，交给暂停三选处理
            (Some(msg), Ok(r)) if r.status.as_deref() == Some("paused") => {
                log::info!("执行轮错误帧归入暂停态：{}", msg);
                Ok(r)
            }
            (Some(msg), Ok(_)) => Err(anyhow::anyhow!("{}", msg)),
            (_, other) => other,
        };
        match res {
            Ok(r) => {
                self.acc_tokens(&r);
                if confirmed {
                    if let Some(c) = r.cost_usd {
                        self.cost += c;
                    }
                    // C-17：判据门禁——无判据的任务不启动（零引擎/零工具调用）。
                    if let Some(nc) = r.needs_criteria.clone() {
                        // 门禁未进入执行：回到流程图确认阶段（保留 GRAD
                        // 全文与目标），用户可修订补充判据后重新确认
                        self.show_needs_crit(&nc);
                        self.gccp.init_node_states();
                        return;
                    }
                    // C-14-07：预算暂停先于「任务完成」判定——引擎的预算
                    // 提示不是任务回复，不落盘、不触发技能蒸馏。
                    if self.observe_run_end(&r) {
                        return;
                    }
                    let cleaned = gccp::strip_task_done(&r.response);
                    self.add_message(MessageRole::Agent, cleaned.clone());
                    // C-17：判据复核结果上屏；完成只认证据，正文 [TASK:DONE]
                    // 不再参与完成判定。
                    self.show_verify(&r);
                    let verified = r
                        .verification
                        .as_ref()
                        .and_then(|v| v.get("ok"))
                        .and_then(|x| x.as_bool())
                        == Some(true);
                    if verified || self.task_state == TaskState::Completed {
                        self.complete_task();
                    }
                } else {
                    self.gccp.grad_plan = r.response.trim().to_string();
                    self.gccp.dag = gccp::parse_dag(&r.response);
                    self.gccp.criteria = gccp::parse_criteria(&r.response);
                    self.gccp.init_node_states();
                    self.add_message(MessageRole::Agent, r.response.clone());
                    self.add_message(
                        MessageRole::System,
                        "已修订流程图，请再次确认：输入「确认」开始执行。".to_string(),
                    );
                }
            }
            Err(e) => {
                // 失败守卫：执行轮失败（网络中断/引擎 error 事件等）不得停留
                // Executing（DAG 节点卡 running、输入行锁死）——回退确认阶段，
                // DAG 复位后用户可「确认」重试或输入修改意见修订流程图。
                if confirmed {
                    self.set_flow_phase(FlowPhase::GradConfirm);
                    self.gccp.init_node_states();
                    // C-14-07：失败必须可见（Failed），不得静默保留执行中
                    self.resume_token = None;
                    self.set_task_state(TaskState::Failed);
                    self.add_message(
                        MessageRole::System,
                        format!(
                            "任务执行失败：{}。可输入「确认」重新执行、输入修改意见修订流程图，或{}。",
                            e,
                            TaskState::choices()
                        ),
                    );
                } else {
                    self.add_message(MessageRole::System, format!("Error: {}", e));
                }
            }
        }
    }

    /// 任务成功收尾：自动提炼经验 → 沉淀为共享技能 → 回到对话模式。
    ///
    /// 这是 Skills 共享技能库的核心闭环：任务成功后不"用过即忘"，
    /// 而是将本次执行过程交给 LLM 提炼为可复用技能（经网关 mem.* 持久化，
    /// 与 CLI 同源），后续任务在 build_context_prompt 中召回匹配技能，越用越强。
    pub(super) fn complete_task(&mut self) {
        log::info!("complete_task: 任务完成信号触发，开始经验蒸馏");
        // DAG 节点全部完成（P2-C 过程可视化收尾）
        self.gccp.mark_all_done();
        let recent = self.memory.recent(40);
        let conv: Vec<String> = recent
            .iter()
            .rev()
            .map(|r| format!("{}: {}", r.role, r.content))
            .collect();
        let conv_text = conv.join("\n");

        if conv_text.trim().is_empty() {
            self.finish_task(false);
        } else {
            let prompt = skills::build_distill_prompt(&conv_text);
            self.dispatch(PendingKind::Distill, &prompt);
        }
    }

    /// 任务收尾（技能蒸馏结果应用后）。
    pub(super) fn finish_task(&mut self, distilled: bool) {
        self.task_mode = false;
        self.set_flow_phase(FlowPhase::Chat);
        self.set_task_control(TaskControl::Running);
        // C-14-07：任务集自然完成是唯一的 Completed 迁移点
        self.set_task_state(crate::gccp::TaskState::Completed);
        self.resume_token = None;
        self.gccp.dag = None;
        log::info!("finish_task: 任务收尾完成（distilled={}）", distilled);
        if !distilled {
            self.add_message(
                MessageRole::System,
                "任务已完成（技能沉淀跳过或失败，详见日志）。".to_string(),
            );
        }
    }

    /// 应用技能蒸馏轮的 LLM 结果。
    pub(super) fn apply_distill_result(&mut self, res: Result<RunResponse>) {
        let distilled = match res {
            Ok(r) => {
                self.acc_tokens(&r);
                match skills::parse_distilled_skill(&r.response) {
                    Some(skill) => match self.skills.save(skill.clone()) {
                        Ok(()) => {
                            self.add_message(
                                MessageRole::System,
                                format!(
                                    "任务完成。经验已自动沉淀为可复用技能「{}」，\
                                     共享技能库现有 {} 条（Agent 可用能力 +1，与 CLI 同源）。",
                                    skill.name,
                                    self.skills.len()
                                ),
                            );
                            true
                        }
                        Err(e) => {
                            // 入队失败即「技能没进网关」：镜像里有、重启后没有，
                            // 只记日志会让用户以为已沉淀（IS-12）。
                            log::error!("skills: save failed: {}", e);
                            self.add_message(
                                MessageRole::System,
                                format!(
                                    "经验未能沉淀为技能（{e}）：本次会话仍可召回，重启后将不存在。"
                                ),
                            );
                            false
                        }
                    },
                    None => {
                        log::warn!("skills: distill output not parseable");
                        false
                    }
                }
            }
            Err(e) => {
                log::warn!("skills: distill call failed: {}", e);
                false
            }
        };
        self.finish_task(distilled);
    }

    /* ==================== 后台 LLM 请求机制 ==================== */
}
