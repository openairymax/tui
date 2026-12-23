// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// GCCP/GRAD 提示词构造子域（0.1.18 拆分自 gccp.rs）。
//
// 职责边界：仅把已确认状态（目标 / 逐轮问答 / 流程图）装配为发给 LLM 的提示词。
// 五问五答采用「逐一询问」模式：每轮只问 1 问，轮次之间让 LLM 基于已答事实思考，
// 使下一问更精准——因此第 N 问提示词必须携带前 N-1 轮的 Q/A 上下文。

use super::GccpState;

/// 第 n 问生成提示词（基于前 n-1 问的回答；LLM 思考后再提下一个问题）。
///
/// round = 1..=5。每轮只问 1 个问题，确保「问一个 → 思考 → 再问下一个」的逐一模式。
pub fn build_qn_prompt(state: &GccpState, round: u8) -> String {
    let mut ctx = format!(
        "你是「任务事实确认」（GCCP）主持人。当前任务目标：\n{}\n\n",
        state.goal
    );

    if round > 1 {
        ctx.push_str("用户已回答以下问题：\n");
        let qa: [(u32, &str, &str); 5] = [
            (1, &state.q1, &state.a1),
            (2, &state.q2, &state.a2),
            (3, &state.q3, &state.a3),
            (4, &state.q4, &state.a4),
            (5, &state.q5, &state.a5),
        ];
        for (n, q, a) in qa.iter().take((round - 1) as usize) {
            ctx.push_str(&format!("Q{}: {}\nA{}: {}\n", n, q, n, a));
        }
        ctx.push_str("\n请思考以上回答（隐含的约束、盲点与歧义），");
    } else {
        ctx.push('请');
    }

    ctx.push_str(&format!(
        "提出任务事实确认的第 {} 个问题（必须直接决定任务成败的关键事实：目标边界、约束、输入、环境、验收标准等）。要求：\n\
         - 只输出一个问题，严格以 Q{}: 开头\n\
         - 不要输出其他任何内容\n",
        round, round
    ));
    ctx
}

/// GRAD（任务流程图确认）生成提示词（基于全部 5 项事实）
pub fn build_grad_prompt(state: &GccpState) -> String {
    // 显式给出原始任务目标：弱模型容易把“生成 GRAD 文档”当成任务本身。
    format!(
        "任务目标（用户原始请求）：\n{goal}\n\n\
         已确认事实（{answered} 项）：\n{facts}\n\
         请为以上任务目标生成执行计划（这是任务的执行流程，不是生成文档本身），\
         严格按以下三个块输出，三块都必须出现：\n\n\
         [GRAD]\n\
         任务目标：一句话\n\
         执行步骤：\n\
         1. 动作\n\
         2. 动作\n\
         验收标准：可验证的完成条件\n\
         [/GRAD]\n\n\
         [DAG]\n\
         {{\"nodes\":[{{\"id\":\"n1\",\"label\":\"动作\"}},{{\"id\":\"n2\",\"label\":\"动作\"}}],\
         \"edges\":[{{\"from\":\"n1\",\"to\":\"n2\"}}]}}\n\
         [/DAG]\n\n\
         [CRITERIA]\n\
         [{{\"type\":\"file\",\"path\":\"/绝对路径\",\"contains\":\"期望内容\"}}]\n\
         [/CRITERIA]\n\n\
         要求：\n\
         - [DAG] 节点与 [GRAD] 执行步骤一致，id 从 n1 递增，label ≤24 字，edges 表达依赖\n\
         - [CRITERIA] 至少 1 条（无可行判据时输出 []），仅允许 type=file（path 绝对路径，contains 可选）、\
         cmd（cmd 可执行命令）、service（port 端口号）、rpc（daemon 与 method 非空）\n\
         - 判据必须可由程序自动取证，用于验证任务目标中的实际结果\n",
        goal = state.goal.trim(),
        answered = state.answered(),
        facts = state.facts()
    )
}

/// 执行轮提交的任务目标（原始目标 + 已确认事实）。
///
/// GRAD 流程图与判据分别由执行轮的其他通道承载：DAG 由服务端 think_d
/// 统一规划并注入 system，判据经 success_criteria 透传。把流程图全文与
/// 「按流程图执行」指令拼进 goal 会污染服务端规划节点与检索上下文。
pub fn build_task_goal(state: &GccpState) -> String {
    let goal = state.goal.trim();
    let facts = state.facts();
    if facts.trim().is_empty() {
        return goal.to_string();
    }
    format!("{goal}\n\n已确认事实：\n{}", facts.trim_end())
}
