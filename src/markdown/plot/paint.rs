// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::engine::grid;
use crate::style;

use super::{Chart, CANVAS_ROWS};

pub(super) fn paint(chart: &Chart, indent: usize, base: Style) -> Vec<Line<'static>> {
    let lead = " ".repeat(indent + 2);
    let mut out: Vec<Line<'static>> = Vec::new();

    if !chart.title.is_empty() {
        out.push(Line::from(vec![
            Span::styled(lead.clone(), Style::default()),
            Span::styled(
                grid::clip(&chart.title, chart.avail),
                base.fg(style::accent()).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if !chart.ylabel.is_empty() {
        out.push(Line::from(vec![
            Span::styled(lead.clone(), Style::default()),
            Span::styled(
                grid::clip(&chart.ylabel, chart.avail),
                base.fg(style::dim()).add_modifier(Modifier::ITALIC),
            ),
        ]));
    }
    if !chart.legend.is_empty() {
        let mut content: Vec<Span<'static>> = Vec::new();
        for (i, (name, color)) in chart.legend.iter().enumerate() {
            if i > 0 {
                content.push(Span::styled("  ".to_string(), Style::default()));
            }
            content.push(Span::styled("── ".to_string(), base.fg(*color)));
            content.push(Span::styled(name.clone(), base.fg(style::dim())));
        }
        let mut spans = vec![Span::styled(lead.clone(), Style::default())];
        spans.extend(grid::clip_spans(&content, chart.avail));
        out.push(Line::from(spans));
    }

    for r in 0..CANVAS_ROWS {
        let mut spans = vec![
            Span::styled(lead.clone(), Style::default()),
            Span::styled(
                format!("{:>w$} ", chart.ylab[r], w = chart.gutter),
                base.fg(style::dim()),
            ),
        ];
        let mut run = String::new();
        let mut cur: Option<(Color, Option<Color>)> = None;
        for c in 0..chart.cols {
            let i = r * chart.cols + c;
            let (glyph, fg) = glyph_at(chart, i);
            let bg = if chart.neg[i] {
                Some(style::surface_2())
            } else {
                None
            };
            if cur != Some((fg, bg)) {
                if !run.is_empty() {
                    if let Some((f, b)) = cur {
                        spans.push(run_span(&run, f, b, base));
                    }
                }
                run.clear();
                cur = Some((fg, bg));
            }
            run.push(glyph);
        }
        if !run.is_empty() {
            if let Some((f, b)) = cur {
                spans.push(run_span(&run, f, b, base));
            }
        }
        out.push(Line::from(spans));
    }

    out.push(Line::from(vec![
        Span::styled(lead.clone(), Style::default()),
        Span::styled(format!("{:>w$} ", "", w = chart.gutter), Style::default()),
        Span::styled(x_row(chart), base.fg(style::dim())),
    ]));

    if !chart.xlabel.is_empty() {
        out.push(Line::from(vec![
            Span::styled(lead, Style::default()),
            Span::styled(
                grid::clip(&chart.xlabel, chart.avail),
                base.fg(style::dim()).add_modifier(Modifier::ITALIC),
            ),
        ]));
    }
    out
}

/// x 刻度行：标签居中于其列位，重叠者丢弃后到者（宁可少标，不可糊成一片）。
fn x_row(chart: &Chart) -> String {
    let mut row = vec![' '; chart.cols];
    let mut last = 0usize;
    for (c, s) in &chart.xlab {
        let n = s.chars().count();
        let start = c.saturating_sub(n / 2);
        if start < last {
            continue;
        }
        for (k, gc) in s.chars().enumerate() {
            if start + k < chart.cols {
                row[start + k] = gc;
            }
        }
        last = start + n + 1;
    }
    row.into_iter().collect()
}

fn glyph_at(chart: &Chart, i: usize) -> (char, Color) {
    let bits = chart.canvas.dots[i];
    if bits != 0 {
        let o = chart.canvas.owner[i].saturating_sub(1) as usize;
        let glyph = char::from_u32(0x2800 + bits as u32).unwrap_or(' ');
        return (glyph, palette(o));
    }
    match chart.mark[i] {
        '─' | '│' => (chart.mark[i], style::dim()),
        '·' => ('·', style::faint()),
        _ => (' ', style::text()),
    }
}

fn run_span(s: &str, fg: Color, bg: Option<Color>, base: Style) -> Span<'static> {
    let mut st = base.fg(fg);
    if let Some(b) = bg {
        st = st.bg(b);
    }
    Span::styled(s.to_string(), st)
}

/// 序列调色板（与图例一一对应；颜色取自本仓设计令牌，无第二套调色板）。
pub(super) fn palette(i: usize) -> Color {
    match i % 6 {
        0 => style::primary(),
        1 => style::accent(),
        2 => style::success(),
        3 => style::magenta(),
        4 => style::cyan(),
        _ => style::warning(),
    }
}

