// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 底部快捷键行：单行克制提示，仅当前面板为强调色；完整键位表在帮助面板。

use crate::app::{ActivePanel, App};
use crate::style;
use ratatui::{
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

/// 当前面板的简写（非对话面板时在提示行首位强调，保证状态可见）。
fn active_hint(p: ActivePanel) -> Option<(&'static str, &'static str)> {
    match p {
        ActivePanel::Help => Some(("F1", "帮助")),
        ActivePanel::Config => Some(("F2", "设置")),
        ActivePanel::Logs => Some(("F3", "日志")),
        ActivePanel::Memory => Some(("F4", "记忆")),
        ActivePanel::Plugins => Some(("F5", "插件")),
        ActivePanel::Board => Some(("F6", "看板")),
        ActivePanel::Events => Some(("F7", "事件")),
        ActivePanel::BackendLog => Some(("F9", "后端")),
        _ => None,
    }
}

/// 单行底部提示：宽度窄时自动只保留最常用键位。
pub(super) fn render_shortcuts(f: &mut Frame, area: Rect, app: &App) {
    let mut spans: Vec<Span> = Vec::with_capacity(12);
    if let Some((key, label)) = active_hint(app.active_panel) {
        spans.push(Span::styled(
            format!("{key} {label}"),
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ));
    }
    push_hint(&mut spans, "F1", "帮助");
    if area.width >= 60 {
        push_hint(&mut spans, "/", "命令");
    }
    push_hint(&mut spans, "Enter", "发送");
    if area.width >= 78 {
        push_hint(&mut spans, "Ctrl+X", "中止");
    }
    if area.width >= 90 {
        push_hint(&mut spans, "Tab", &format!("焦点 {}", app.focus_name()));
    }
    push_hint(&mut spans, "Ctrl+C", "退出");

    f.render_widget(
        Paragraph::new(Line::from(spans))
            .alignment(Alignment::Left)
            .style(Style::default().bg(style::surface())),
        area,
    );
}

fn push_hint(spans: &mut Vec<Span<'static>>, key: &str, label: &str) {
    if !spans.is_empty() {
        spans.push(Span::styled("  ", Style::default()));
    }
    spans.push(Span::styled(
        key.to_string(),
        Style::default().fg(style::faint()),
    ));
    spans.push(Span::styled(
        format!(" {label}"),
        Style::default().fg(style::dim()),
    ));
}
