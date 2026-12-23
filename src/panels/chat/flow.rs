// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 任务流头部与流式尾段（0.1.9 W8）：GCCP/GRAD/执行中引导区 +
// 流式工具/思考链/打字机气泡尾段。头部与消息块行数无关（恒物化，
// 规模有界）；尾段随流式状态每帧现算（本就 O(流长)，与旧行为一致）。

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::app::{App, ChatMessage, MessageRole};
use crate::budget::{MAX_TOOL_TEXT_BYTES, THINKING_PREVIEW_MAX_CHARS};
use crate::engine::grid;
use crate::engine::project::timeline::{Entry, Kind};
use crate::gccp::FlowPhase;
use crate::style;

use super::block;

/// 思考动效帧（Braille spinner，Claude 风格轻量旋转；0.1s 一帧）。
/// 相较文字循环（t→th→…）更克制优雅：仅一个字符宽度，不跳动文本。
const THINKING: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// 任务节点运行动效（◐◓◑◒ 顺时针旋转，0.5s 一帧）。
/// 执行期间多个节点并行 Running 时同步旋转，传达"进行中"的层次动态
/// （2.3.9：层级动态细致处理；2.3.15 Claude 美学——状态可见且不喧宾夺主）。
const NODE_SPIN: [&str; 4] = ["◐", "◓", "◑", "◒"];

/// 2.3.14：根据思考链模型轨映射双思考标签（区分实时思考状态）。
///   t2 模型思考 → [Dual Slow Think]（慢思考）
///   t1-f 模型思考 → [Dual Fast Think]（快思考）
///   t1-p 模型思考 → [Dual Prof Think]（专业思考）
/// 未识别（通用对话/llm_d 默认模型）→ 通用 [Dual Think]。
///
/// C-19：判据只认 `llm.slots_get` 的 effective 三角色 model_id 精确相等，
/// 不再按 env 字符串模糊匹配——env 值可为端点 URL 或与 model_id 不同名，
/// 模糊匹配会把不同角色的模型误标到同一轨。
fn dual_think_label(app: &App) -> &'static str {
    let model = app.stream_reasoning_model.as_str();
    if model.is_empty() {
        return "[Dual Think]";
    }
    const LABELS: [&str; 3] = ["[Dual Slow Think]", "[Dual Fast Think]", "[Dual Prof Think]"];
    for (i, slot) in app.slot_models.iter().enumerate() {
        if !slot.is_empty() && slot == model {
            return LABELS[i];
        }
    }
    "[Dual Think]"
}

/// 任务流阶段头部：GCCP 五问进度 / GRAD 确认（含 DAG 依赖图）/ 执行中（含进度与中止提示）。
pub(super) fn render_header(out: &mut Vec<Line<'static>>, app: &App, width: usize) {
    match app.flow_phase {
        FlowPhase::Chat => {}
        FlowPhase::GccpRound(_) => {
            let answered = app.gccp.answered();
            let dots: String = (1..=5)
                .map(|i| {
                    let done = match i {
                        1 => !app.gccp.a1.trim().is_empty(),
                        2 => !app.gccp.a2.trim().is_empty(),
                        3 => !app.gccp.a3.trim().is_empty(),
                        4 => !app.gccp.a4.trim().is_empty(),
                        _ => !app.gccp.a5.trim().is_empty(),
                    };
                    if done {
                        "●"
                    } else {
                        "○"
                    }
                })
                .collect();
            out.push(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled("任务事实确认", Style::default().fg(style::primary())),
                Span::styled(" ", Style::default()),
                Span::styled(dots, Style::default().fg(style::primary())),
                Span::styled(
                    format!("  {answered}/5"),
                    Style::default().fg(style::faint()),
                ),
            ]));
            out.push(Line::raw(""));
        }
        FlowPhase::GccpClarify => {
            // 服务端 GCCP 目标澄清（P-A）：问题集已由 think.process 回传，
            // 逐条展示（id + 问题 + 提示），等待用户作答后携带 gccp_answers 重发。
            out.push(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled("目标澄清", Style::default().fg(style::primary())),
                Span::styled(
                    "  请回答以下问题（逐行作答，或输入「跳过」放弃本轮问答）",
                    Style::default().fg(style::dim()),
                ),
            ]));
            out.push(Line::raw(""));
            if let Some(p) = &app.gccp_pending {
                for (i, q) in p.questions.iter().enumerate() {
                    let done = p.answers.contains_key(&q.id);
                    let marker = if done { "●" } else { "○" };
                    let mut spans = vec![Span::styled(
                        format!("  {marker} "),
                        Style::default().fg(style::primary()),
                    )];
                    spans.push(Span::styled(
                        format!("{}. {}", i + 1, q.question),
                        Style::default().fg(if done {
                            style::faint()
                        } else {
                            style::accent()
                        }),
                    ));
                    if !q.hint.is_empty() {
                        spans.push(Span::styled(
                            format!("  （{}）", q.hint),
                            Style::default().fg(style::faint()),
                        ));
                    }
                    out.push(Line::from(spans));
                }
                out.push(Line::raw(""));
            }
        }
        FlowPhase::GradConfirm => {
            out.push(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    "任务流程图确认",
                    Style::default()
                        .fg(style::magenta())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "  输入「确认」开始执行，或输入修改意见",
                    Style::default().fg(style::dim()),
                ),
            ]));
            out.push(Line::raw(""));
            // 结构化 DAG 依赖图（LLM 生成 [DAG] 块 → 解析成功时渲染）
            if let Some(dag) = &app.gccp.dag {
                let dag_width = width.saturating_sub(6).max(40);
                for line in crate::gccp::render_dag_lines(dag, dag_width) {
                    out.push(Line::from(vec![
                        Span::styled("  ", Style::default()),
                        Span::styled(line, Style::default().fg(style::accent())),
                    ]));
                }
                out.push(Line::raw(""));
            }
        }
        FlowPhase::Executing => {
            // 任务集执行中：阶段徽章 + DAG 节点数（若有）+ 人工控制状态提示
            let node_hint = app
                .gccp
                .dag
                .as_ref()
                .filter(|d| !d.is_empty())
                .map(|d| format!(" · {} 个步骤", d.node_count()))
                .unwrap_or_default();
            // C-14-07：阻断态（暂停/失败/未验证）一律替换「执行中」文案并
            // 给出三选，避免运行态被静默呈现为仍在执行。状态只认 task_state
            // （事件驱动），本地不再持有暂停态。
            let (title, tail) = if app.task_state.is_blocked() {
                (
                    format!("任务集{}", app.task_state.label()),
                    format!("  {}", crate::gccp::TaskState::choices()),
                )
            } else {
                let hint = match app.task_control {
                    crate::gccp::TaskControl::Aborted => "  ✕ 已中止",
                    crate::gccp::TaskControl::Running => "  Ctrl+X 中止",
                };
                (format!("任务集执行中{node_hint}"), hint.to_string())
            };
            out.push(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    title,
                    // 苹果轻量字重风格：无粗体，暖黄
                    Style::default().fg(style::warning()),
                ),
                Span::styled(tail, Style::default().fg(style::dim())),
            ]));

            // DAG 节点状态持续渲染（P2-C 过程可视化；2026-08-21 增甘特式进度条）：
            // 总体进度条（▰ 完成 / ▱ 未完成）+ 逐节点状态（◐ 运行中 · ● 完成
            // · ✕ 失败 · ○ 未达）；分支符号（├/└）标注节点层级，与 C 版 airy_cli 一致。
            if let Some(dag) = &app.gccp.dag {
                if !dag.is_empty() {
                    out.push(Line::raw(""));
                    let n = dag.nodes.len();
                    // 甘特式总体进度条：已完成节点 / 总数（进度可视化）
                    let done = app
                        .gccp
                        .node_states
                        .iter()
                        .filter(|s| **s == crate::gccp::NodeState::Done)
                        .count();
                    let bar_w = width.saturating_sub(24).clamp(12, 40);
                    let bar = gantt_bar(done, n, bar_w);
                    out.push(Line::from(vec![
                        Span::styled("    ", Style::default()),
                        Span::styled("进度", Style::default().fg(style::primary())),
                        Span::styled(" ", Style::default()),
                        Span::styled(
                            bar.clone(),
                            Style::default().fg(if done == n {
                                style::success()
                            } else {
                                style::warning()
                            }),
                        ),
                        Span::styled(format!("  {done}/{n}"), Style::default().fg(style::faint())),
                    ]));
                    for (i, node) in dag.nodes.iter().enumerate() {
                        let state = app
                            .gccp
                            .node_states
                            .get(i)
                            .copied()
                            .unwrap_or(crate::gccp::NodeState::Pending);
                        // 运行动效：Running 节点 ◐◓◑◒ 随时间旋转（0.5s 一帧），
                        // 并行节点同步转动，层级状态"活"起来（2.3.9）
                        let spin = if state == crate::gccp::NodeState::Running {
                            NODE_SPIN[(app.session_start.elapsed().as_millis() / 500) as usize % 4]
                        } else {
                            "◐"
                        };
                        let (mark, color) = match state {
                            crate::gccp::NodeState::Pending => ("○", style::faint()),
                            crate::gccp::NodeState::Running => (spin, style::warning()),
                            crate::gccp::NodeState::Done => ("●", style::success()),
                            crate::gccp::NodeState::Failed => ("✕", style::danger()),
                        };
                        // 分支符号：末节点 └，其余 ├（层级先导）
                        let branch = if i == n - 1 { "└─" } else { "├─" };
                        // 节点行：状态标记 + 标签 + 甘特式状态短条（宽度足够时）
                        let mut spans = vec![
                            Span::styled("    ", Style::default()),
                            Span::styled(branch, Style::default().fg(style::faint())),
                            Span::styled(" ", Style::default()),
                            Span::styled(mark, Style::default().fg(color)),
                            Span::styled(" ", Style::default()),
                            Span::styled(node.label.clone(), Style::default().fg(style::text())),
                        ];
                        if width >= 56 {
                            spans.push(Span::styled("  ", Style::default()));
                            spans.push(Span::styled(
                                node_state_bar(state),
                                Style::default().fg(color),
                            ));
                        }
                        out.push(Line::from(spans));
                    }
                }
            }
            for line in timeline_lines(&app.run_tl, width) {
                out.push(line);
            }
            out.push(Line::raw(""));
        }
    }
}

/// 运行时间线（X6-02a）：任务头、计划步骤与工具调用按依赖序成列。
///
/// 排序在归并侧已定，这里只做版式：类别用分支符区分（任务头 ◈、步骤与
/// 工具 ├/└），状态取 D-13 八态的字形与颜色。标签按显示宽度裁剪，全角
/// 内容不会右溢；状态串留在行尾，窄屏先让标签、再让状态。
fn timeline_lines(entries: &[Entry], width: usize) -> Vec<Line<'static>> {
    if entries.is_empty() {
        return Vec::new();
    }
    // 缩进 4 + 分支符 2 + 间隔 1 + 字形 1 + 间隔 1 = 9；行尾状态串按字符
    // 计数，标签预算随状态长度收缩，整行不超过视口宽度。
    const PREFIX: usize = 9;
    let mut out: Vec<Line<'static>> = Vec::with_capacity(entries.len() + 1);
    out.push(Line::from(vec![
        Span::styled("  ", Style::default()),
        Span::styled("时间线", Style::default().fg(style::primary())),
        Span::styled(
            format!("  {} 条", entries.len()),
            Style::default().fg(style::faint()),
        ),
    ]));
    for (i, entry) in entries.iter().enumerate() {
        let mark = entry.mark();
        let tail = 2 + entry.state.chars().count();
        let budget = width.saturating_sub(PREFIX + tail).max(4);
        let last = i + 1 == entries.len();
        let branch = match (entry.kind, last) {
            (Kind::Task, _) => "◈",
            (_, true) => "└─",
            (_, false) => "├─",
        };
        out.push(Line::from(vec![
            Span::styled("    ", Style::default()),
            Span::styled(branch, Style::default().fg(style::faint())),
            Span::styled(" ", Style::default()),
            Span::styled(mark.glyph(), Style::default().fg(mark.color())),
            Span::styled(" ", Style::default()),
            Span::styled(
                grid::clip(&entry.label, budget),
                Style::default().fg(style::text()),
            ),
            Span::styled(format!("  {}", entry.state), Style::default().fg(style::faint())),
        ]));
    }
    out
}

/// 流式尾段：工具状态行 + 打字机气泡 + 统一状态行（已受理/思考中/生成中 + 耗时）。
/// 均为瞬态内容（每帧现算），不参与行高缓存。
pub(super) fn render_tail(out: &mut Vec<Line<'static>>, app: &App, width: usize) {
    // 流式工具状态行（SSE tool_call/tool_result 事件，Claude Code 风格：
    // 工具调用时显示 [Sub <tool> Agent] 状态，不污染正文气泡）
    for evt in app.stream_tool_events.iter() {
        out.push(Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(evt.clone(), Style::default().fg(style::tool_fg())),
        ]));
    }

    // 流式输出：SSE 增量块已累计在 streaming_text，实时渲染为「Airymax」气泡
    // （完成后由 apply_stream_result 落为正式消息）
    if app.loading && !app.streaming_text.is_empty() {
        // 增量到达即整块上屏（0.1.18 §5A.3 W4 B2：本地打字机已移除，逐字观感
        // 由服务端真流式给出）；尾随光标块表示"仍在生成"。
        // 单 cell 预算（0.1.19 §6.10 #6）：超 64KiB 的流式正文同样头尾各半
        // 折叠，尾段随增量滚动更新；落定消息走 add_message 的统一裁剪。
        let preview = crate::engine::fold::cap(&app.streaming_text, MAX_TOOL_TEXT_BYTES)
            .unwrap_or_else(|| app.streaming_text.clone());
        let streaming_msg = ChatMessage {
            role: MessageRole::Agent,
            content: format!("{}▍", preview),
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            id: ChatMessage::NO_ID,
            // 流式预览属于本回合：落定时以同回合的正式消息替换（IS-24）。
            turn: app.turn,
            original_bytes: app.streaming_text.len(),
        };
        block::render(out, &streaming_msg, width, false, false);
    }

    if app.loading {
        // 统一状态行（0.1.18 B2-7）：请求发出后首个 busy 帧（主循环 50ms
        // 节拍）即出现「已受理」，请求与可见反馈之间不再有零反馈窗口
        // （V2.3）；随后按阶段演进为「思考中 / 生成中」，并始终附带已耗时
        // 计数——首字与整轮耗时在用户面同源可读（V2.1 的分段证据之一）。
        // 耗时读 §6.7 #5 的节流快照：250ms 一刷，不逐帧重算。
        let frame = (app.session_start.elapsed().as_millis() / 100) as usize % THINKING.len();
        let secs = app.busy_shown_secs;
        let thinking = app.streaming_text.is_empty() && !app.stream_reasoning.is_empty();
        let mut spans = vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                format!(" {} ", THINKING[frame]),
                Style::default().fg(style::faint()),
            ),
        ];
        if !app.streaming_text.is_empty() {
            spans.push(Span::styled("生成中", Style::default().fg(style::faint())));
            spans.push(Span::styled(
                format!(" · {:.1}s", secs),
                Style::default().fg(style::faint()),
            ));
        } else if !thinking {
            spans.push(Span::styled("已受理", Style::default().fg(style::faint())));
            spans.push(Span::styled(
                format!(" · {:.1}s", secs),
                Style::default().fg(style::faint()),
            ));
        } else {
            // 思考链实时可见：模型轨标签区分快/慢/专业思考，计时与预览
            // 由下方折叠块承载（§6.2 #3），状态行只留字数。
            spans.push(Span::styled(
                dual_think_label(app),
                Style::default().fg(style::primary()),
            ));
            spans.push(Span::styled(
                format!(" · {} 字", app.stream_reasoning.chars().count()),
                Style::default().fg(style::faint()),
            ));
        }
        out.push(Line::from(spans));
        if thinking {
            render_think_preview(out, app, width);
        }
    }
}

/// thinking 折叠预览（§6.2 #3）：流式期间显示前
/// `THINKING_PREVIEW_MAX_CHARS` 字符与「思考中 · N s」计时，超出部分折起；
/// 回合落定（`loading` 结束）即自动收起，原文仍经 Alt+E 按需取用。
///
/// 按字符（非字节）钳位，UTF-8 边界天然安全；逐行按显示宽度裁剪，
/// 全角内容不会右溢。
fn render_think_preview(out: &mut Vec<Line<'static>>, app: &App, width: usize) {
    let secs = app
        .stream_reasoning_start
        .map(|t| t.elapsed().as_secs())
        .unwrap_or(0);
    out.push(Line::from(vec![
        Span::styled("  ╭ ", Style::default().fg(style::faint())),
        Span::styled(
            format!("思考中 · {secs}s"),
            Style::default()
                .fg(style::warning())
                .add_modifier(Modifier::BOLD),
        ),
    ]));

    let preview: String = app
        .stream_reasoning
        .chars()
        .take(THINKING_PREVIEW_MAX_CHARS)
        .collect();
    let budget = width.saturating_sub(4).max(8);
    for line in preview.lines() {
        out.push(Line::from(vec![
            Span::styled("  │ ", Style::default().fg(style::faint())),
            Span::styled(grid::clip(line, budget), Style::default().fg(style::dim())),
        ]));
    }

    let total = app.stream_reasoning.chars().count();
    let folded = total.saturating_sub(THINKING_PREVIEW_MAX_CHARS);
    let tail = if folded > 0 {
        format!("  ╰ … 已折叠 {folded} 字（Alt+E 查看全文）")
    } else {
        "  ╰ Alt+E 查看全文".to_string()
    };
    out.push(Line::from(Span::styled(
        tail,
        Style::default().fg(style::faint()),
    )));
}

/// 甘特式总体进度条：▰ 完成 / ▱ 未完成（按完成比例填充，2026-08-21）。
fn gantt_bar(done: usize, total: usize, width: usize) -> String {
    if total == 0 || width == 0 {
        return String::new();
    }
    let filled = done.saturating_mul(width) / total;
    let empty = width.saturating_sub(filled);
    format!("{}{}", "▰".repeat(filled), "▱".repeat(empty))
}

/// 节点状态短进度条（4 格，甘特式）：
/// Done=▰▰▰▰ · Running=▰▱▱▱ · Pending=▱▱▱▱ · Failed=✕✕✕✕
fn node_state_bar(state: crate::gccp::NodeState) -> &'static str {
    match state {
        crate::gccp::NodeState::Done => "▰▰▰▰",
        crate::gccp::NodeState::Running => "▰▱▱▱",
        crate::gccp::NodeState::Pending => "▱▱▱▱",
        crate::gccp::NodeState::Failed => "✕✕✕✕",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 甘特式进度条：按完成比例填充 ▰/▱，边界（0/满/除零）安全。
    #[test]
    fn gantt_bar_fills_by_ratio() {
        assert_eq!(gantt_bar(0, 4, 8), "▱▱▱▱▱▱▱▱");
        assert_eq!(gantt_bar(4, 4, 8), "▰▰▰▰▰▰▰▰");
        assert_eq!(gantt_bar(2, 4, 8), "▰▰▰▰▱▱▱▱");
        // 除零 / 零宽：安全返回空
        assert_eq!(gantt_bar(1, 0, 8), "");
        assert_eq!(gantt_bar(1, 4, 0), "");
    }

    fn tl(kind: Kind, seq: u64, label: &str, state: &str) -> Entry {
        Entry {
            kind,
            seq,
            id: label.to_string(),
            label: label.to_string(),
            state: state.to_string(),
        }
    }

    fn row_text(line: &Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// X6-02a：时间线按归并序成列，类别分支符与八态字形同时上屏。
    #[test]
    fn timeline_renders_order_and_glyphs() {
        let rows = [
            tl(Kind::Task, 1, "t1", "executing"),
            tl(Kind::Step, 2, "读取依赖", "planned"),
            tl(Kind::Tool, 3, "read", "ok"),
        ];
        let lines = timeline_lines(&rows, 80);
        assert_eq!(lines.len(), 4, "标题一行 + 三条目");
        assert!(row_text(&lines[0]).contains("时间线"));
        assert!(row_text(&lines[1]).contains("◈ ◐ t1"));
        assert!(row_text(&lines[2]).contains("├─ ◌ 读取依赖"));
        assert!(row_text(&lines[3]).contains("└─ ● read  ok"));
    }

    /// X6-02a：无条目时不占屏，也不留孤立标题。
    #[test]
    fn timeline_empty_emits_nothing() {
        assert!(timeline_lines(&[], 80).is_empty());
    }

    /// 节点状态短条：四态映射与标记一致。
    #[test]
    fn node_state_bar_maps_states() {
        use crate::gccp::NodeState;
        assert_eq!(node_state_bar(NodeState::Done), "▰▰▰▰");
        assert_eq!(node_state_bar(NodeState::Running), "▰▱▱▱");
        assert_eq!(node_state_bar(NodeState::Pending), "▱▱▱▱");
        assert_eq!(node_state_bar(NodeState::Failed), "✕✕✕✕");
    }
}
