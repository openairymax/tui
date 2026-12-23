// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 看板列声明与状态映射：列宽、图标、语义色、分组优先级与中文标签。

use ratatui::{
    layout::Alignment,
    style::{Color, Style},
};

use crate::client::HallBoardEntry;
use crate::engine::comp::table::Column;
use crate::engine::comp::Width;
use crate::style;

/// 状态图标（2.3.10 细化：执行/等待/调度/完成/失败/取消各自独立图示）
fn state_icon(state: &str) -> &'static str {
    match state {
        "completed" => "✓",
        "running" => "▶",
        "pending" => "○",
        "scheduled" => "◷",
        "failed" => "✗",
        "canceled" => "⊘",
        _ => "•",
    }
}

/// 状态语义色（与 C 版 cli_panel_state_color 对齐）
fn state_color(state: &str) -> Color {
    match state {
        "completed" => style::success(),
        "failed" | "canceled" => style::danger(),
        "running" | "pending" | "scheduled" => style::warning(),
        _ => style::dim(),
    }
}

/// 8 格块状进度条（▰ 已填充 / ▱ 未填充；单行面板保持紧凑，视觉更清晰）
fn mini_bar(prog: f64) -> String {
    let p = prog.clamp(0.0, 1.0);
    let filled = (p * 8.0).round() as usize;
    let mut s = String::new();
    for i in 0..8 {
        s.push(if i < filled { '▰' } else { '▱' });
    }
    s
}

/// 状态分组优先级（2.3.10 排序编排：执行中 → 等待/调度 → 完成 → 失败/取消，
/// 组内保持最新在前，视觉上"进行中的事最醒目"）。
/// pub(crate)：app.rs 的 board_selected_exec 必须与渲染用同一排序，
/// 否则高亮行与 Enter 详情错位（混合状态时渲染按 rank 分组、详情按
/// 时间倒序取索引 → 选中/回放的不是同一条任务）。
pub(crate) fn state_rank(state: &str) -> u8 {
    match state {
        "running" => 0,
        "pending" | "scheduled" => 1,
        "completed" => 2,
        "failed" | "canceled" => 3,
        _ => 4,
    }
}

pub(super) fn state_of(e: &HallBoardEntry) -> &str {
    if e.state.is_empty() {
        "unknown"
    } else {
        &e.state
    }
}

fn pct(e: &HallBoardEntry) -> u64 {
    (e.progress * 100.0).round() as u64
}

/// 看板列声明（X3-07a）：原有 24/12 列两处写死槽宽由 table 的 Min/Max
/// 约束取代，宽度按可用空间求解，窄屏下不再右溢（IS-34）。
pub(super) fn columns() -> Vec<Column<HallBoardEntry>> {
    vec![
        Column::new(
            Width::Min(12),
            Alignment::Left,
            |e| {
                (
                    format!("{} {}", state_icon(state_of(e)), e.workflow_name),
                    Style::default().fg(style::text()),
                )
            },
            |e| e.workflow_name.to_lowercase(),
        ),
        Column::new(
            Width::Max(12),
            Alignment::Left,
            |e| {
                (
                    state_of(e).to_string(),
                    Style::default().fg(state_color(state_of(e))),
                )
            },
            // 键只含分组 rank：等值键由稳定排序保持「组内最新在前」
            |e| format!("{:02}", state_rank(state_of(e))),
        ),
        Column::new(
            Width::Max(14),
            Alignment::Right,
            |e| {
                (
                    format!("{} {:>3}%", mini_bar(e.progress), pct(e)),
                    Style::default().fg(style::accent()),
                )
            },
            |e| format!("{:03}", pct(e)),
        ),
        Column::new(
            // 末列吸收余量（X3-07a）：右对齐，余量体现为左侧留白，
            // 与「列宽之和恰好铺满」的旧观感一致，但不再右溢。
            Width::Flex(1),
            Alignment::Right,
            |e| {
                (
                    format!("#{}", e.task_id),
                    Style::default().fg(style::faint()),
                )
            },
            |e| format!("{:020}", e.task_id),
        ),
    ]
}

/// 状态中文标签（头部过滤提示用）
pub(super) fn state_cn(state: &str) -> &'static str {
    match state {
        "completed" => "完成",
        "running" => "执行中",
        "pending" => "待处理",
        "scheduled" => "已调度",
        "failed" => "失败",
        "canceled" => "已取消",
        _ => "未知",
    }
}
