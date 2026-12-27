// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 状态条与会话 tab 栏：品牌、连接灯、运行数据段、阶段与降级告警。

use crate::app::{dep_cn, App};
use crate::engine::grid;
use crate::engine::session::SessionView;
use crate::gccp::FlowPhase;
use crate::style;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

/// 会话 tab 栏：`1 标题  2 标题`，当前 tab 以主色文字与浅底高亮。
/// Alt+1..9 切换 · Ctrl+T 新建；命中登记按显示宽度推进（X5-07c）。
pub(super) fn render_tab_bar(f: &mut Frame, area: Rect, view: &SessionView, app: &mut App) {
    let mut spans: Vec<Span> = vec![Span::styled(" ", Style::default())];
    let right = area.right();
    let mut x = area.x.saturating_add(1);
    for (i, tab) in view.tabs().iter().enumerate() {
        let active = view.active_index() == i;
        let title = grid::clip(tab.title(), 16);
        let label = format!(" {} {} ", i + 1, title);
        let w = grid::width(label.as_str()) as u16;
        if x < right {
            app.hits.push(
                crate::engine::hit::Zone::Tab { n: i + 1 },
                crate::engine::hit::Area::new(x, area.y, (right - x).min(w), area.height),
            );
        }
        x = x.saturating_add(w).saturating_add(2);
        spans.push(Span::styled(
            label,
            Style::default()
                .fg(if active { style::primary() } else { style::dim() })
                .bg(style::surface_3())
                .add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ));
        spans.push(Span::styled("  ", Style::default()));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(style::surface_2())),
        area,
    );
}

/// 系统状态条（顶部 1 行）。窄屏只留品牌、连接与时间，避免信息堆叠。
pub(super) fn render_hero(f: &mut Frame, area: Rect, app: &App) {
    let (light, label, warn) = app.link.label();
    let color = match (warn, app.link.is_online()) {
        (true, _) => style::warning(),
        (false, true) => style::success(),
        (false, false) => style::danger(),
    };
    let now = chrono::Local::now().format("%H:%M:%S").to_string();
    let ver = app
        .gateway_version
        .clone()
        .unwrap_or_else(|| env!("AIRY_RT_VERSION").to_string());

    let mut spans: Vec<Span> = vec![
        Span::styled(
            "◈ AirymaxRT",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" v{ver}  "), Style::default().fg(style::faint())),
        Span::styled(light, Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {label}"), Style::default().fg(color)),
        Span::styled(format!("  {now}"), Style::default().fg(style::dim())),
    ];

    if area.width >= 72 {
        let model_text = if app.model.is_empty() {
            "默认模型".to_string()
        } else {
            app.model.clone()
        };
        spans.push(seg());
        spans.push(Span::styled(model_text, Style::default().fg(style::text())));
        spans.push(Span::styled(
            format!("  {} tok · ${:.4}", app.tok_text(), app.cost),
            Style::default().fg(style::dim()),
        ));
        let (badge, badge_color) = phase_badge(app.flow_phase);
        let badge_text = match app.flow_phase {
            FlowPhase::GccpRound(_) => format!("任务事实确认 {}/5", app.gccp.answered()),
            _ => badge,
        };
        spans.push(seg());
        spans.push(Span::styled(
            badge_text,
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        ));
        if app.task_state == crate::gccp::TaskState::Paused {
            spans.push(Span::styled(
                "  ⏸ 已暂停",
                Style::default()
                    .fg(style::warning())
                    .add_modifier(Modifier::BOLD),
            ));
        } else if let crate::gccp::TaskControl::Aborted = app.task_control {
            spans.push(Span::styled(
                "  ✕ 已中止",
                Style::default()
                    .fg(style::danger())
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    if let Some(dep) = app.health.worst() {
        spans.push(seg());
        spans.push(Span::styled(
            format!("▲ degraded: {}", dep_cn(dep)),
            Style::default().fg(style::warning()),
        ));
    }
    if app.render_degraded {
        spans.push(seg());
        spans.push(Span::styled(
            "⚠ 渲染降级 · 重连中",
            Style::default()
                .fg(style::danger())
                .add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(style::bar())),
        area,
    );
}

fn seg() -> Span<'static> {
    Span::styled("  │   ", Style::default().fg(style::separator()))
}

fn phase_badge(phase: FlowPhase) -> (String, ratatui::style::Color) {
    match phase {
        FlowPhase::Chat => ("对话".into(), style::dim()),
        FlowPhase::GccpRound(_) => ("任务事实确认".into(), style::primary()),
        FlowPhase::GccpClarify => ("目标澄清".into(), style::primary()),
        FlowPhase::GradConfirm => ("任务流程图确认".into(), style::magenta()),
        FlowPhase::Executing => ("任务集".into(), style::warning()),
    }
}
