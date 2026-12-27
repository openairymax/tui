// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.

//! 空态欢迎区：品牌、能力一句话与输入引导；运行态数据由顶部状态条独占。

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::app::App;
use crate::engine::grid;
use crate::style;

/// 空态欢迎（无消息时）：极简居中层次，避免彩色胶囊与多段信息堆叠。
pub(super) fn append(out: &mut Vec<Line<'static>>, width: usize, height: usize, app: &App) {
    if width < 44 {
        out.push(Line::from(vec![
            Span::styled(
                "◈ AirymaxRT",
                Style::default()
                    .fg(style::primary())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  输入消息开始，或键入 / 查看命令",
                Style::default().fg(style::dim()),
            ),
        ]));
        return;
    }

    let content_max = width.saturating_sub(4).max(16);
    let mut hero: Vec<Line<'static>> = Vec::new();

    let brand = Line::from(vec![
        Span::styled(
            "◈ AirymaxRT",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  极境智能体运行平台", Style::default().fg(style::dim())),
    ]);
    hero.push(center_line(&brand.spans, content_max));

    hero.push(Line::raw(""));
    let mut caps: Vec<Span> = Vec::new();
    for (i, name) in ["对话", "任务", "工具", "记忆"].iter().enumerate() {
        if i > 0 {
            caps.push(Span::styled("  ·  ", Style::default().fg(style::faint())));
        }
        caps.push(Span::styled(
            (*name).to_string(),
            Style::default().fg(style::text()),
        ));
    }
    hero.push(center_line(&caps, content_max));
    hero.push(Line::raw(""));

    let hint = Line::from(Span::styled(
        "输入消息开始，或键入 / 查看命令",
        Style::default().fg(style::faint()),
    ));
    hero.push(center_line(&hint.spans, content_max));

    let proj = app
        .project_context
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(line) = proj {
        let disp = grid::clip(line, content_max.saturating_sub(8));
        let row = Line::from(vec![
            Span::styled("项目  ", Style::default().fg(style::faint())),
            Span::styled(disp, Style::default().fg(style::dim())),
        ]);
        hero.push(center_line(&row.spans, content_max));
    }

    let lead = height.saturating_sub(hero.len()).saturating_sub(2) / 2;
    for _ in 0..lead {
        out.push(Line::raw(""));
    }
    out.extend(hero);
}

fn center_line(spans: &[Span<'static>], content_max: usize) -> Line<'static> {
    let pad = content_max.saturating_sub(grid::line_w(spans)) / 2;
    let mut out = Vec::with_capacity(spans.len() + 1);
    if pad > 0 {
        out.push(Span::raw(" ".repeat(pad)));
    }
    out.extend(spans.iter().cloned());
    Line::from(out)
}
