// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// GCCP/GRAD 流程状态子域（0.1.18 拆分自 gccp.rs）。
//
// 职责边界：任务流阶段状态机（FlowPhase）、执行控制态（TaskControl）、
// 「五问五答 + 流程图」状态容器（GccpState）与 DAG 节点状态（NodeState）。
// 本文件只管状态与状态迁移，不生成提示词（prompt.rs）、不解析 LLM 输出（parse.rs）。

use super::dag::TaskDag;

/// 任务流阶段状态机
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowPhase {
    /// 普通对话（非任务集）
    Chat,
    /// 任务事实确认（GCCP）第 N 轮：等待用户回答第 N 问（N = 1..=5）
    GccpRound(u8),
    /// 服务端 GCCP 目标澄清（P-A 两段式交互）：think.process 返回
    /// gccp_need_interaction，等待用户回答问题集（见 GccpPending）
    GccpClarify,
    /// 任务流程图确认（GRAD）：等待用户确认流程图
    GradConfirm,
    /// 任务集执行中
    Executing,
}

/// 任务集执行控制状态（人工中止）
///
/// 只承载「用户按过中止键」这一本地事实；暂停不在本枚举内——暂停是
/// 运行结果的事实态，唯一来源是 `task_state` 事件（C-15 / D-13），
/// 见 [`TaskState::Paused`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskControl {
    /// 正常运行
    Running,
    /// 用户中止（Ctrl+X）：后台请求已取消，状态徽章展示中止态；
    /// 下次发起新交互（start_pending 等）时自动复位为 Running
    Aborted,
}

impl TaskControl {
    pub fn label(self) -> &'static str {
        match self {
            TaskControl::Running => "运行中",
            TaskControl::Aborted => "已中止",
        }
    }
}

/// 任务集生命周期状态（C-14-07）。
///
/// 迁移的事实源是协议终态（`run_end.status`；D-13 落地后由 `task_state`
/// 事件取代），**不解析正文标记**。暂停同属本状态（`Paused`），不再由
/// 本地按键自持；与 TaskControl 正交：后者只记用户中止动作，本状态是
/// 运行结果的事实态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskState {
    /// 执行中（默认）
    #[default]
    Executing,
    /// 已完成（任务集终态）
    Completed,
    /// 预算暂停：可凭 resume_token 从断点续跑
    Paused,
    /// 失败：非预算类中断，需用户裁决
    Failed,
    /// 未验证（C-17）：判据无法取证，内容可交付但不得显示已完成
    Unverified,
}

impl TaskState {
    pub fn label(self) -> &'static str {
        match self {
            TaskState::Executing => "执行中",
            TaskState::Completed => "已完成",
            TaskState::Paused => "已暂停",
            TaskState::Failed => "已失败",
            TaskState::Unverified => "未验证",
        }
    }

    /// 阻断态：必须由用户三选后才能推进，禁止静默停留执行中。
    pub fn is_blocked(self) -> bool {
        matches!(self, TaskState::Paused | TaskState::Failed | TaskState::Unverified)
    }

    /// 终态：任务集已收口，后续结果帧不得再改写（D-13 冲突仲裁用）。
    pub fn is_terminal(self) -> bool {
        matches!(self, TaskState::Completed | TaskState::Failed | TaskState::Unverified)
    }

    /// 三选提示：界面徽章与系统消息共用同一文案，避免两处漂移。
    pub fn choices() -> &'static str {
        "「继续」断点续跑 · 「放弃」结束任务 · 「查看失败步骤」检查失败调用"
    }
}

/// 协议状态名 → 任务集状态（D-13 唯一映射点）。
///
/// task_state 事件与 run_end.status 共用本函数，避免两条通道各写一套
/// match 而漂移；未知状态返回 None（宽容读取，不猜测）。
pub fn task_state_of(s: &str) -> Option<TaskState> {
    match s {
        "submitted" | "planned" | "executing" => Some(TaskState::Executing),
        "completed" => Some(TaskState::Completed),
        "paused" => Some(TaskState::Paused),
        "failed" | "cancelled" => Some(TaskState::Failed),
        "unverified" => Some(TaskState::Unverified),
        _ => None,
    }
}

impl FlowPhase {
    /// 状态栏展示名（中文术语）
    #[allow(dead_code)] // 单测使用；UI 按阶段匹配颜色自行展示
    pub fn label(self) -> &'static str {
        match self {
            FlowPhase::Chat => "对话",
            FlowPhase::GccpRound(_) => "任务事实确认",
            FlowPhase::GccpClarify => "目标澄清",
            FlowPhase::GradConfirm => "任务流程图确认",
            FlowPhase::Executing => "任务集",
        }
    }

    /// 输入框提示（引导用户作答）
    pub fn input_hint(self) -> String {
        match self {
            FlowPhase::GccpRound(n) => format!("回答第 {} 问：", n),
            FlowPhase::GccpClarify => {
                "回答 GCCP 澄清问题（空行逐条，或「跳过」放弃本轮问答）".to_string()
            }
            FlowPhase::GradConfirm => "输入「确认」通过流程图，或输入修改意见：".to_string(),
            // 普通对话 / 执行中：无引导语，前缀 ❯ 已足够
            FlowPhase::Chat | FlowPhase::Executing => String::new(),
        }
    }
}

/// GCCP 五问五答 + GRAD 流程图状态
#[derive(Debug, Clone, Default)]
pub struct GccpState {
    /// 任务目标（LLM 判定为大任务集时的原始输入）
    pub goal: String,
    pub q1: String,
    pub a1: String,
    pub q2: String,
    pub a2: String,
    pub q3: String,
    pub a3: String,
    pub q4: String,
    pub a4: String,
    pub q5: String,
    pub a5: String,
    /// GRAD 任务流程图（用户确认后进入执行）
    pub grad_plan: String,
    /// GRAD 结构化 DAG（由 [DAG] 块解析，用于可视化；解析失败时为 None）
    pub dag: Option<TaskDag>,
    /// GRAD 机器可验证判据（由 [CRITERIA] 块解析的 JSON 数组；无有效条目时为 None）
    pub criteria: Option<String>,
    /// DAG 节点执行状态（顺序与 dag.nodes 一致；无 dag 时为空数组）
    pub node_states: Vec<NodeState>,
}

/// DAG 节点执行状态（P2-C 过程可视化：Executing 阶段持续渲染）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeState {
    /// 未开始
    #[default]
    Pending,
    /// 执行中
    Running,
    /// 已完成
    Done,
    /// 执行失败/跳过（预留：逐节点失败反馈接线后构造）
    #[allow(dead_code)]
    Failed,
}

impl GccpState {
    /// 清空状态
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 初始化 DAG 节点状态（解析出 dag 后调用）：全部 Pending
    pub fn init_node_states(&mut self) {
        if let Some(dag) = &self.dag {
            self.node_states = vec![NodeState::Pending; dag.nodes.len()];
        } else {
            self.node_states.clear();
        }
    }

    /// 任务开始执行：全部节点进入 Running（无逐节点反馈时的诚实中间态）
    pub fn mark_all_running(&mut self) {
        for s in self.node_states.iter_mut() {
            if *s == NodeState::Pending {
                *s = NodeState::Running;
            }
        }
    }

    /// 任务完成：全部节点标记 Done
    pub fn mark_all_done(&mut self) {
        for s in self.node_states.iter_mut() {
            *s = NodeState::Done;
        }
    }

    /// 汇总 5 项已确认事实（Q+A 交错，供 GRAD 与后续执行使用）
    pub fn facts(&self) -> String {
        let mut out = String::new();
        for (q, a) in [
            (&self.q1, &self.a1),
            (&self.q2, &self.a2),
            (&self.q3, &self.a3),
            (&self.q4, &self.a4),
            (&self.q5, &self.a5),
        ] {
            if q.trim().is_empty() {
                continue;
            }
            out.push_str(&format!("Q: {}\nA: {}\n", q.trim(), a.trim()));
        }
        out
    }

    /// 已作答的问题数（a1-a5 非空计数，用于状态栏进度展示）
    pub fn answered(&self) -> usize {
        [&self.a1, &self.a2, &self.a3, &self.a4, &self.a5]
            .iter()
            .filter(|a| !a.trim().is_empty())
            .count()
    }
}
