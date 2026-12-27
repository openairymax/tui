// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 向导渲染：圆角卡片、步骤轨道、字段行与键帽 footer；文案取自 steps（SSoT）。
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use crate::engine::grid;
use crate::style;

use super::lang::Lang;
use super::state::WizardState;
use super::steps::{form_step, FieldSpec, LANG_CHOICES, START_CHOICES, TOTAL_STEPS};
use super::text::byte_to_char;

/// 全屏渲染向导：暖石主题圆角卡片 + 步骤轨道 + 键帽提示。
pub fn render(f: &mut Frame, area: Rect, w: &WizardState) {
    f.render_widget(
        Paragraph::new(Text::raw("")).style(Style::default().bg(style::bg())),
        area,
    );

    if area.width < 28 || area.height < 8 {
        render_compact(f, area, w);
        return;
    }

    let card_w = (area.width as usize).clamp(28, 76).min(area.width as usize);
    let inner_w = card_w.saturating_sub(4).max(16);
    let mut lines: Vec<Line> = Vec::new();
    let active = match w.step {
        1 => build_welcome(&mut lines, w, inner_w),
        2 => build_start(&mut lines, w, inner_w),
        _ => build_form(&mut lines, w, inner_w),
    };
    push_footer(&mut lines, w.step, inner_w, w.effective_lang.zh());

    let max_h = area.height as usize;
    let want_h = (lines.len() + 2).max(8).min(max_h);
    let x = area.x + (area.width.saturating_sub(card_w as u16)) / 2;
    let y = area.y + (area.height.saturating_sub(want_h as u16)) / 2;
    let card = Rect {
        x,
        y,
        width: card_w as u16,
        height: want_h as u16,
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(style::primary()))
        .style(Style::default().bg(style::surface()))
        .title(Line::from(vec![
            Span::styled(
                " ◈ AirymaxRT ",
                Style::default()
                    .fg(style::on_color())
                    .bg(style::primary())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  首次启动 · Setup ", Style::default().fg(style::dim())),
        ]));
    let inner = block.inner(card);
    f.render_widget(block, card);

    let win = (inner.height as usize).max(1);
    let view: Vec<Line> = if lines.len() <= win {
        let pad = (win - lines.len()) / 2;
        let mut v = vec![Line::raw(""); pad];
        v.extend(lines);
        v
    } else {
        let max_top = lines.len() - win;
        let top = active.saturating_sub(2).min(max_top);
        lines.into_iter().skip(top).take(win).collect()
    };
    f.render_widget(
        Paragraph::new(Text::from(view))
            .style(Style::default().bg(style::surface()).fg(style::text())),
        inner,
    );
}

fn render_compact(f: &mut Frame, area: Rect, w: &WizardState) {
    let width = area.width as usize;
    let height = area.height as usize;
    let mut lines: Vec<Line> = Vec::new();
    let active = match w.step {
        1 => build_welcome(&mut lines, w, width),
        2 => build_start(&mut lines, w, width),
        _ => build_form(&mut lines, w, width),
    };
    push_footer(&mut lines, w.step, width, w.effective_lang.zh());
    let view = if lines.len() <= height {
        lines
    } else {
        let top = active.saturating_sub(1).min(lines.len() - height);
        lines.into_iter().skip(top).take(height).collect()
    };
    f.render_widget(
        Paragraph::new(Text::from(view)).style(Style::default().bg(style::bg())),
        area,
    );
}

/// (中文, English) 文案对按语言取值
fn t<'a>(zh: bool, pair: (&'a str, &'a str)) -> &'a str {
    if zh {
        pair.0
    } else {
        pair.1
    }
}

/// 步骤 1：欢迎 + 界面语言选择（中英双语展示）。返回选中选项行的行号。
fn build_welcome(lines: &mut Vec<Line>, w: &WizardState, width: usize) -> usize {
    let detected = Lang::detect();
    let detected_hint = match detected {
        Lang::Chinese => "简体中文",
        _ => "English",
    };

    push_header(
        lines,
        1,
        "欢迎使用 AirymaxRT",
        Some("极境智能体运行平台 · AI Agent Runtime Platform"),
        width,
    );
    lines.push(centered_styled(
        "请选择界面语言 · Choose language",
        width,
        Style::default().fg(style::text()).add_modifier(Modifier::BOLD),
    ));
    lines.push(centered_styled(
        &format!("已检测到 · Detected: {}", detected_hint),
        width,
        Style::default().fg(style::faint()),
    ));
    lines.push(Line::raw(""));

    let opt_start = lines.len();
    for (i, lang) in LANG_CHOICES.iter().enumerate() {
        let label = match lang {
            Lang::Auto => format!("{}  · 推荐", lang.label()),
            _ => lang.label().to_string(),
        };
        lines.push(option_line(i == w.choice_cursor, &label));
    }
    opt_start + w.choice_cursor.min(LANG_CHOICES.len().saturating_sub(1))
}

/// 步骤 2：想怎么开始？（文案随步骤 1 所选语言切换）。返回选中行行号。
fn build_start(lines: &mut Vec<Line>, w: &WizardState, width: usize) -> usize {
    let zh = w.effective_lang.zh();

    push_header(
        lines,
        2,
        t(zh, ("想怎么开始？", "How would you like to start?")),
        Some(t(
            zh,
            (
                "选择配置方式，稍后可随时用 /hiairy 重开向导",
                "Pick a path; reopen with /hiairy anytime",
            ),
        )),
        width,
    );

    let mut active = 0usize;
    for (i, c) in START_CHOICES.iter().enumerate() {
        if i == w.choice_cursor {
            active = lines.len();
        }
        lines.push(option_line(i == w.choice_cursor, t(zh, c.label)));
        for dl in desc_lines(t(zh, c.desc), width) {
            lines.push(dl);
        }
        lines.push(Line::raw(""));
    }
    active
}

/// 表单步骤（3/4/5）：标题 + 副标题 + 可见字段 + 动作按钮。返回选中
/// 字段/动作按钮所在行号。
fn build_form(lines: &mut Vec<Line>, w: &WizardState, width: usize) -> usize {
    let Some(spec) = form_step(w.step) else {
        return 0;
    };
    let zh = w.effective_lang.zh();

    push_header(
        lines,
        w.step,
        t(zh, spec.title),
        spec.subtitle.map(|s| t(zh, s)),
        width,
    );

    let visible = spec.visible(w.mode_local());
    let mut active = 0usize;
    for (pos, &idx) in visible.iter().enumerate() {
        if pos == w.field_cursor {
            active = lines.len();
        }
        field_line(lines, w, pos, idx, &spec.fields[idx], zh);
        lines.push(Line::raw(""));
    }
    if w.field_cursor >= visible.len() {
        active = lines.len();
    }
    lines.push(option_line(
        w.field_cursor >= visible.len(),
        t(zh, spec.action),
    ));
    active
}

/// 卡片内页眉：步骤轨道 + 主标题 + 说明 + 细分割线。
fn push_header(
    lines: &mut Vec<Line>,
    step: u8,
    title: &str,
    subtitle: Option<&str>,
    width: usize,
) {
    lines.push(Line::raw(""));
    lines.push(step_rail(step, width));
    lines.push(Line::raw(""));
    lines.push(centered_styled(
        title,
        width,
        Style::default()
            .fg(style::primary())
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(sub) = subtitle {
        for piece in grid::wrap(sub, width) {
            lines.push(centered_styled(
                &piece,
                width,
                Style::default().fg(style::dim()),
            ));
        }
    }
    lines.push(Line::raw(""));
    lines.push(centered_styled(
        &"─".repeat(width.saturating_sub(8).clamp(8, 44)),
        width,
        Style::default().fg(style::border()),
    ));
    lines.push(Line::raw(""));
}

/// 步骤轨道：已完成 ● / 当前 ◉ / 待完成 ○，右侧显示序号。
fn step_rail(step: u8, width: usize) -> Line<'static> {
    let step = step.max(1);
    let mut spans: Vec<Span<'static>> = Vec::new();
    for i in 1..=TOTAL_STEPS {
        if i > 1 {
            spans.push(Span::styled("─", Style::default().fg(style::faint())));
        }
        let (mark, color) = if i < step {
            ("●", style::primary())
        } else if i == step {
            ("◉", style::accent())
        } else {
            ("○", style::faint())
        };
        spans.push(Span::styled(
            mark,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        format!("  步骤 {} / {}", step, TOTAL_STEPS),
        Style::default().fg(style::dim()),
    ));
    let used = grid::line_w(&spans);
    let pad = width.saturating_sub(used) / 2;
    let mut out = vec![Span::raw(" ".repeat(pad))];
    out.extend(spans);
    Line::from(out)
}

fn centered_styled(text: &str, width: usize, style: Style) -> Line<'static> {
    let pad = width.saturating_sub(grid::width(text)) / 2;
    Line::from(Span::styled(format!("{}{}", " ".repeat(pad), text), style))
}

/// 单个表单字段行：`▸ 标签[值]` + 编辑光标 + 说明。
fn field_line(
    lines: &mut Vec<Line>,
    w: &WizardState,
    pos: usize,
    idx: usize,
    f: &FieldSpec,
    zh: bool,
) {
    let selected = w.field_cursor == pos;
    let editing = selected && w.editing;
    let (bar, marker, mstyle) = if selected {
        (
            "▌",
            "▸",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (" ", " ", Style::default().fg(style::dim()))
    };
    let raw = w.form.get(idx).map(|x| x.value.as_str()).unwrap_or("");
    let value = if editing {
        // 编辑态：窗口跟随插入点滚动——长文本（API Key / base_url）不截断，
        // 始终可见光标附近内容；edit_pos 为字节索引，先折算字符索引再开窗
        // （0.1.8：把字节索引当字符索引切片曾致 CJK 字段 panic）。
        window_value(raw, w.edit_pos)
    } else if f.masked && !raw.is_empty() {
        masked_value(raw)
    } else {
        raw.to_string()
    };
    let value_style = if editing {
        Style::default()
            .fg(style::primary())
            .bg(style::surface_3())
            .add_modifier(Modifier::BOLD)
    } else if value.is_empty() {
        Style::default().fg(style::faint()).bg(style::surface_2())
    } else {
        Style::default().fg(style::text()).bg(style::surface_2())
    };
    let label_w = if zh { 10 } else { 12 };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{} {} ", bar, marker),
            Style::default()
                .fg(style::accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:<w$}", t(zh, f.label), w = label_w),
            Style::default()
                .fg(if selected {
                    style::primary()
                } else {
                    style::dim()
                })
                .add_modifier(if selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(format!(" [ {} ]", value), value_style),
        Span::styled(" ", Style::default().bg(style::surface())),
    ]));
    if !editing {
        for dl in desc_lines(t(zh, f.hint), 64) {
            lines.push(dl);
        }
    }
    if selected {
        lines.push(Line::raw(""));
    }
}

/// 编辑窗口：48 字符可视段跟随插入点，越界前缀 …，▍ 标示插入点。
fn window_value(raw: &str, edit_pos: usize) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let n = chars.len();
    let cpos = byte_to_char(raw, edit_pos.min(raw.len()));
    let max_vis = 48usize;
    let mut start = cpos.saturating_sub(max_vis / 2);
    if start + max_vis > n {
        start = n.saturating_sub(max_vis);
    }
    let prefix_ell = start > 0;
    let inner = cpos.saturating_sub(start);
    let head: String = chars[start..(start + inner).min(n)].iter().collect();
    let tail: String = chars[(start + inner).min(n)..(start + max_vis).min(n)]
        .iter()
        .collect();
    if prefix_ell {
        format!("…{}▍{}", head, tail)
    } else {
        format!("{}▍{}", head, tail)
    }
}

/// 掩码值：非编辑态仅显示尾 4 字符（按字符取，避免多字节切片 panic）。
fn masked_value(raw: &str) -> String {
    let nc = raw.chars().count();
    if nc > 4 {
        let tail: String = raw.chars().skip(nc - 4).collect();
        format!("{}…{}", "•".repeat(12), tail)
    } else {
        "•".repeat(nc)
    }
}

/// 底部键帽提示：按当前语言单行展示，减少视觉噪声。
fn push_footer(lines: &mut Vec<Line>, step: u8, width: usize, zh: bool) {
    lines.push(Line::raw(""));
    let items: &[(&str, &str)] = if step >= 3 {
        if zh {
            &[
                ("↑↓", "字段"),
                ("Enter", "编辑/切换"),
                ("Tab", "下一项"),
                ("Esc", "返回"),
            ]
        } else {
            &[
                ("↑↓", "Field"),
                ("Enter", "Edit/Toggle"),
                ("Tab", "Next"),
                ("Esc", "Back"),
            ]
        }
    } else if zh {
        &[("↑↓", "移动"), ("1-3", "直达"), ("Enter", "确认"), ("Esc", "跳过")]
    } else {
        &[
            ("↑↓", "Move"),
            ("1-3", "Select"),
            ("Enter", "Confirm"),
            ("Esc", "Skip"),
        ]
    };
    let mut spans = Vec::new();
    for (i, (key, desc)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ·  ", Style::default().fg(style::faint())));
        }
        spans.push(Span::styled(
            format!(" {} ", key),
            Style::default()
                .fg(style::accent())
                .bg(style::surface_2())
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {}", desc),
            Style::default().fg(style::dim()),
        ));
    }
    let used = grid::line_w(&spans);
    let pad = width.saturating_sub(used) / 2;
    let mut out = vec![Span::raw(" ".repeat(pad))];
    out.extend(spans);
    lines.push(Line::from(out));
}

/// 选项行：选中 → 侧边强调条 + ▸ 主色加粗；未选中 → 灰暗
fn option_line(selected: bool, text: &str) -> Line<'static> {
    let (bar, marker, style) = if selected {
        (
            "▌",
            "▸",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (" ", " ", Style::default().fg(style::dim()))
    };
    Line::from(vec![
        Span::styled(
            format!(" {} {} ", bar, marker),
            Style::default()
                .fg(style::accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(text.to_string(), style),
    ])
}

/// 选项说明行（灰暗、缩进对齐选项文字；超长按显示宽度换行）
fn desc_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for piece in grid::wrap(text, width.saturating_sub(8).max(10)) {
        out.push(Line::from(Span::styled(
            format!("      {}", piece),
            Style::default().fg(style::faint()),
        )));
    }
    if out.is_empty() {
        out.push(Line::raw(""));
    }
    out
}
