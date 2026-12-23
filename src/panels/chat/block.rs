// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 对话消息块渲染（0.1.9 W8）：单条消息 → 行块、回合分隔线、思考链块内折叠。
//
// 折叠从旧「全局行区间折叠」改为「块内折叠」：每条 System 消息的行区间
// 互不重叠且恰为一个块，块内截断与旧全局区间折叠严格等价。

use ratatui::{
    prelude::Stylize,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::app::{App, ChatMessage, MessageRole};
use crate::engine::grid;
use crate::style;

/// 长回复折叠（2026-08-17，与 C 版 airy_cli 对齐）：折叠仅作用于 System
/// 消息（Agent 最终答复不折叠，完整展示）。渲染行数超过 FOLD_MAX_LINES
/// 时，live 视口只显示前 FOLD_KEEP_LINES 行 + 折叠尾；Alt+O 浏览展开
/// （0.1.7：与滚动解耦，展开会改变总行数导致视口跳变）。
/// 0.1.18 B4：思考链不再生成 System 消息（改由 Alt+E 独立视图按需查看），
/// 本折叠退化为长错误/提示摘要的收束。阈值与 C 版 CLI_REPLY_FOLD_MAX=6 一致。
pub(super) const FOLD_MAX_LINES: usize = 6;
pub(super) const FOLD_KEEP_LINES: usize = 3;

/// 内容统一缩进列数。
const INDENT: usize = 4;

/// 工具角色（调用/结果）：连续工具消息紧凑呈现（Claude Code 风格，间不留空行）。
pub(super) fn is_tool(role: MessageRole) -> bool {
    matches!(role, MessageRole::ToolCall | MessageRole::ToolResult)
}

/// 回合分隔线：`── Worked for Ns · N tok · $x ──`（Claude Code 惯例，C 版 airy_cli 同款）。
///
/// 展示上一回合耗时 + 会话累计用量；无已结算回合（首回合）时降级为细分隔线。
/// 行数恒 2（分隔线 + 空行），虚拟化按固定行数计（view::SEP_LINES）。
pub(super) fn push_turn_separator(out: &mut Vec<Line<'static>>, app: &App) {
    let (elapsed, metrics) = match app.last_turn_elapsed {
        Some(started) => {
            let secs = started.elapsed().as_secs_f64();
            (
                format!(" Worked for {:.1}s", secs),
                format!(" · {} tok · ${:.4}", app.tok_text(), app.cost),
            )
        }
        None => (String::new(), String::new()),
    };
    let sep = "─".repeat(6);
    let text = format!("{}{}{}{}", sep, elapsed, metrics, sep);
    out.push(Line::from(Span::styled(
        text,
        Style::default().fg(style::faint()),
    )));
    out.push(Line::raw(""));
}

/// 渲染一条消息为一个行块：角色头部 + 内容 +（非 compact 时）尾部空行；
/// System 思考链长块块内折叠。
///
/// 角色命名规范（与 C 版 airy_cli / 文档 03-cli-reference 对齐）：
///   [For Thee]       青   用户（操作者）输入
///   [Super Agent]    绿   agentrt 本体：最终答复与决策
///   [Dual Think]     黄   系统级思考：GCCP / 双思考 / 蓝图路由轨迹
///   [Sub xxx Agent]  品红 子代理与执行体（xxx = 代理类型，取自工具名）
/// 时间戳展示在头部行；内容固定缩进 4 列；用户消息以气泡背景色块区分，
/// 其余角色左对齐流式。工具调用/结果单行紧凑预览（截断 + …）。
pub(super) fn render(
    out: &mut Vec<Line<'static>>,
    msg: &ChatMessage,
    width: usize,
    compact: bool,
    expanded: bool,
) {
    let start = out.len();
    push_header(out, msg);
    push_content(out, msg, width, expanded);
    // 消息间留白（替代粗分隔线，视觉更轻）；连续工具消息（compact）不插空行
    if !compact {
        out.push(Line::raw(""));
    }
    if msg.role == MessageRole::System {
        fold_block(out, start, expanded);
    }
}

/// 头部行：角色名（加粗语义色）+ 状态图标 + 时间戳（极弱色）。
fn push_header(out: &mut Vec<Line<'static>>, msg: &ChatMessage) {
    let (name, color) = match msg.role {
        MessageRole::User => ("[For Thee]".to_string(), style::primary()),
        MessageRole::Agent => ("[Super Agent]".to_string(), style::success()),
        MessageRole::System => ("[Dual Think]".to_string(), style::dim()),
        MessageRole::ToolCall | MessageRole::ToolResult => {
            // [Sub <tag> Agent]：tag 取工具 id（D-11 起工具行以原始 id 开头
            // 并附参数摘要）。角色标签只表达"这是子代理/执行体"，不随目录
            // 加载状态变化——否则同一条消息会在目录异步到达前后换标签。
            let first = msg.content.split_whitespace().next().unwrap_or("");
            let first = first.split('（').next().unwrap_or(first);
            let is_jsonish =
                first.starts_with('{') || first.starts_with('[') || first.starts_with('"');
            let name = if first.is_empty() || is_jsonish {
                "[Sub exec Agent]".to_string()
            } else {
                format!("[Sub {first} Agent]")
            };
            // 工具调用品红（调用侧）· 工具结果青（回传侧），Claude Code 风格
            let c = if msg.role == MessageRole::ToolCall {
                style::magenta()
            } else {
                style::cyan()
            };
            (name, c)
        }
    };

    // 状态图标（头部行右侧，语义色）：调用 ✓ 成功 / ✗ 失败（content 含
    // 「（失败）」标记判定，2026-08-17 适配过程化格式）；结果 ▸ 回传。
    let (icon, icon_color) = match msg.role {
        MessageRole::ToolCall => {
            if msg.content.contains("（失败）") {
                (" ✗", style::danger())
            } else {
                (" ✓", style::success())
            }
        }
        MessageRole::ToolResult => (" ▸", style::faint()),
        _ => ("", style::faint()),
    };

    out.push(Line::from(vec![
        Span::styled(
            name,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            icon.to_string(),
            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {}", msg.timestamp),
            Style::default().fg(style::faint()),
        ),
    ]));
}

/// 内容段：统一固定缩进 4 列（Claude 式克制排版）。工具行为单行紧凑
/// 预览（点击可展开该条，X5-11a）；其余走 markdown 渲染；用户消息叠加
/// 气泡背景色块。
fn push_content(out: &mut Vec<Line<'static>>, msg: &ChatMessage, width: usize, expanded: bool) {
    // 工具调用/结果与思考链为次要信息：轻量 dim 色
    let base = match msg.role {
        MessageRole::ToolCall | MessageRole::ToolResult | MessageRole::System => {
            Style::default().fg(style::dim())
        }
        _ => Style::default().fg(style::text()),
    };

    if msg.content.is_empty() {
        out.push(Line::from(Span::styled(
            format!("{:width$}（空）", "", width = INDENT),
            Style::default().fg(style::faint()),
        )));
    } else if is_tool(msg.role) {
        let max = width.saturating_sub(INDENT + 3).max(8);
        if expanded {
            // 展开态：逐行原样铺开（工具参数/结果是机器载荷，不做 markdown）。
            for raw in msg.content.lines() {
                out.push(Line::from(Span::styled(
                    format!("{:width$}{}", "", grid::clip(raw, max), width = INDENT),
                    base,
                )));
            }
        } else {
            let first_line = msg.content.lines().next().unwrap_or("").trim();
            // 预览截断按显示宽度裁决（此前按字符数取，全角首行必然右溢并挤掉时间戳）；
            // clip 在截断时自带省略号，故多行提示只在首行未截断时补，避免出现双省略号。
            let truncated = grid::width(first_line) > max;
            let mut preview = grid::clip(first_line, max);
            if !truncated && msg.content.lines().count() > 1 {
                preview.push('…');
            }
            out.push(Line::from(Span::styled(
                format!("{:width$}{}", "", preview, width = INDENT),
                base,
            )));
        }
        // 折叠说明（0.1.19 §6.10 #6）：工具预览只取首行，体内的截断标记与
        // 原始字节数都不可见，故单独补一行「已折叠 · 原始 N KiB」。
        if msg.original_bytes > msg.content.len() {
            out.push(Line::from(Span::styled(
                format!(
                    "{:width$}└ 已折叠 · 原始 {} KiB",
                    "",
                    msg.original_bytes / 1024,
                    width = INDENT
                ),
                Style::default().fg(style::faint()),
            )));
        }
    } else {
        // 身份键取稳定消息 id；流式哨兵（NO_ID）是逐帧增长的半成品，旁路缓存
        let key = (msg.id != ChatMessage::NO_ID).then_some(crate::engine::view::Key::msg(msg.id));
        let mut rendered = crate::engine::cache::render_md(key, &msg.content, INDENT, width, base);
        // 用户消息：气泡背景色块（Claude 式左右分层）；Airymax 回复左对齐流式
        if msg.role == MessageRole::User {
            for line in rendered.iter_mut() {
                let bg = style::surface_active();
                let spans: Vec<Span<'static>> =
                    line.spans.iter().map(|s| s.clone().bg(bg)).collect();
                *line = Line::from(spans);
            }
        }
        out.extend(rendered);
    }
}

/// 块内折叠：`[start, out.len())` 为一个 System 块。首行是角色头部，折叠
/// 只作用于内容行——保留头部 + 前 FOLD_KEEP_LINES 行内容 + 折叠尾（展开态/
/// 短块原样保留）。错误卡片据此保证「成因/修复/展开入口」三行行动项在折叠
/// 后仍可见（§6.6 #1：诊断附注不得顶替原始错误）。
fn fold_block(out: &mut Vec<Line<'static>>, start: usize, expanded: bool) {
    if expanded || out.len() - start <= FOLD_MAX_LINES {
        return;
    }
    // 头部行不计入折叠额度，故内容保留额度从 start + 1 起算。
    let keep = start + 1 + FOLD_KEEP_LINES;
    let more = out.len() - keep;
    out.truncate(keep);
    out.push(Line::from(Span::styled(
        format!("  └ … {more} more lines · Alt+O 展开"),
        Style::default().fg(style::faint()),
    )));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ChatMessage;

    fn msg(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_string(),
            timestamp: "00:00:00".to_string(),
            id: ChatMessage::NO_ID,
            turn: 0,
            original_bytes: content.len(),
        }
    }

    /// 角色命名规范：头部行必须为 [For Thee]/[Super Agent]/[Dual Think]/[Sub xxx Agent]。
    #[test]
    fn role_headers_follow_naming_scheme() {
        let cases = [
            (MessageRole::User, "[For Thee]", "hi"),
            (MessageRole::Agent, "[Super Agent]", "hello!"),
            (MessageRole::System, "[Dual Think]", "GCCP 提示"),
            (
                MessageRole::ToolCall,
                "[Sub web_fetch Agent]",
                "web_fetch {\"url\":\"x\"}",
            ),
            (MessageRole::ToolResult, "[Sub exec Agent]", "{\"ok\":1}"),
        ];
        for (role, expect_head, content) in cases.iter() {
            let mut lines: Vec<Line<'static>> = Vec::new();
            render(&mut lines, &msg(*role, content), 80, false, false);
            assert!(!lines.is_empty(), "role {:?}: 应至少渲染头部行", role);
            let head = lines[0].to_string();
            assert!(
                head.starts_with(expect_head),
                "role {:?}: 头部应为 '{}'，实际 '{}'",
                role,
                expect_head,
                head
            );
        }
    }

    /// 子代理 tag 兜底：空内容 / 无工具名时回退 "exec"。
    #[test]
    fn sub_agent_tag_fallback() {
        let mut lines: Vec<Line<'static>> = Vec::new();
        render(
            &mut lines,
            &msg(MessageRole::ToolResult, ""),
            80,
            false,
            false,
        );
        assert!(lines[0].to_string().starts_with("[Sub exec Agent]"));
    }

    /// D-11：未登记工具不回退隐藏，仍以原始 tool_id 标注（[Sub <id> Agent]）。
    #[test]
    fn tool_tag_keeps_raw_id() {
        let mut lines: Vec<Line<'static>> = Vec::new();
        let m = msg(
            MessageRole::ToolCall,
            "very_long_tool_name_that_exceeds_budget args",
        );
        render(&mut lines, &m, 80, false, false);
        let head = lines[0].to_string();
        assert!(
            head.starts_with("[Sub very_long_tool_name_that_exceeds_budget Agent]"),
            "head={}",
            head
        );
    }

    /// X6-03b：未知工具不得被隐藏——渲染文本保留原始 id，且不得出现「已隐藏」。
    #[test]
    fn unknown_tool_is_never_hidden() {
        let mut lines: Vec<Line<'static>> = Vec::new();
        let m = msg(MessageRole::ToolCall, "weird_tool_xyz payload");
        render(&mut lines, &m, 80, false, false);
        let all: String = lines.iter().map(|l| l.to_string()).collect();
        assert!(
            all.contains("weird_tool_xyz"),
            "未知工具须保留原始 id：{all}"
        );
        assert!(!all.contains("已隐藏"), "未知工具不得被隐藏：{all}");
    }

    /// W2 宽度裁决：工具预览按显示宽度截断（列），全角首行不得越过 width；
    /// 且截断由 clip 自带省略号时不叠加第二个（多行提示仅在未截断时补）。
    #[test]
    fn tool_preview_clips_by_display_width() {
        let width = 24usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        render(
            &mut lines,
            &msg(
                MessageRole::ToolCall,
                "web_fetch 「超长全角参数」：中文内容必须按列宽截断而非按字符数",
            ),
            width,
            true,
            false,
        );
        let body = lines.last().unwrap().to_string();
        assert!(
            grid::width(&body) <= width,
            "预览越过 width={width}: {body:?} w={}",
            grid::width(&body)
        );
        assert_eq!(body.matches('…').count(), 1, "省略号应恰一个: {body:?}");

        // 首行未截断 + 多行 → 保留多行提示省略号（仍只有一个）
        let mut multi: Vec<Line<'static>> = Vec::new();
        render(
            &mut multi,
            &msg(MessageRole::ToolResult, "{\"ok\":1}\nsecond line"),
            40,
            true,
            false,
        );
        let body = multi.last().unwrap().to_string();
        assert!(body.ends_with('…'), "多行应补省略号: {body:?}");
        assert_eq!(body.matches('…').count(), 1, "{body:?}");
    }

    /// §6.10 #6：工具预览只显示首行，折叠后的原始字节数须单独可见；
    /// 未折叠的消息不得多出说明行。
    #[test]
    fn folded_tool_shows_original_size() {
        let plain = msg(MessageRole::ToolResult, "{\"ok\":1}");
        let mut plain_lines: Vec<Line<'static>> = Vec::new();
        render(&mut plain_lines, &plain, 80, true, false);
        let plain_text: String = plain_lines.iter().map(|l| l.to_string()).collect();
        assert!(!plain_text.contains("已折叠"), "未折叠不应有说明行");

        let mut folded = msg(MessageRole::ToolResult, "{\"ok\":1}");
        folded.original_bytes = 70_000;
        let mut lines: Vec<Line<'static>> = Vec::new();
        render(&mut lines, &folded, 80, true, false);
        let tail = lines.last().unwrap().to_string();
        assert!(
            tail.contains("已折叠 · 原始 68 KiB"),
            "说明行须记原始字节数: {tail}"
        );
    }

    /// 块内折叠：长思考链截断为 KEEP 行 + 折叠尾；展开态/短块/Agent 长文不折叠。
    #[test]
    fn fold_block_collapses_long_system() {
        // 段落以空行分隔（markdown 软换行会合并单 \n 行，须逐段独立成块）
        let long: String = (0..12)
            .map(|i| format!("para {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut folded: Vec<Line<'static>> = Vec::new();
        render(
            &mut folded,
            &msg(MessageRole::System, &long),
            80,
            false,
            false,
        );
        assert_eq!(
            folded.len(),
            FOLD_KEEP_LINES + 2,
            "折叠后 = 头部 + KEEP 内容行 + 折叠尾"
        );
        let tail = folded.last().unwrap().to_string();
        assert!(
            tail.contains("more lines") && tail.contains("展开"),
            "折叠尾: {tail}"
        );

        let mut expanded: Vec<Line<'static>> = Vec::new();
        render(
            &mut expanded,
            &msg(MessageRole::System, &long),
            80,
            false,
            true,
        );
        assert!(expanded.len() > FOLD_MAX_LINES, "展开态显示全量");
        let joined: String = expanded.iter().map(|l| l.to_string()).collect();
        assert!(joined.contains("para 11"), "展开态含末段");

        // 短思考链（≤ 阈值）不折叠（行数 = 头部 + 段落 + 段落留白 + 块留白）
        let mut short: Vec<Line<'static>> = Vec::new();
        render(
            &mut short,
            &msg(MessageRole::System, "one line"),
            80,
            false,
            false,
        );
        assert!(
            short.len() <= FOLD_MAX_LINES,
            "短块不应触发折叠: {}",
            short.len()
        );
        assert!(!short.last().unwrap().to_string().contains("more lines"));

        // Agent 最终答复不折叠（完整展示）
        let mut agent: Vec<Line<'static>> = Vec::new();
        render(
            &mut agent,
            &msg(MessageRole::Agent, &long),
            80,
            false,
            false,
        );
        assert!(
            !agent.last().unwrap().to_string().contains("more lines"),
            "答复不折叠"
        );
    }

    /// 折叠块与后续块级联：折叠仅作用于自身区间，不侵蚀相邻块。
    #[test]
    fn fold_block_scoped_to_own_range() {
        let long: String = (0..10)
            .map(|i| format!("seg {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut lines: Vec<Line<'static>> = Vec::new();
        render(&mut lines, &msg(MessageRole::User, "q"), 80, false, false);
        let user_len = lines.len();
        render(
            &mut lines,
            &msg(MessageRole::System, &long),
            80,
            false,
            false,
        );
        assert_eq!(
            lines.len(),
            user_len + FOLD_KEEP_LINES + 2,
            "System 块折叠后总行数"
        );
        // 折叠尾之后继续追加块不受影响
        render(&mut lines, &msg(MessageRole::Agent, "a"), 80, false, false);
        let text: String = lines.iter().map(|l| l.to_string()).collect();
        assert!(text.contains("[Super Agent]"), "后续块完整");
    }
}
