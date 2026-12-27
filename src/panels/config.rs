// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// Config panel rendering.
//
// 2.2.1.5 任务 3 强化：
//   (a) 模型 API Key 便捷配置节：列出 secrets.env 已知 Key（值脱敏显示后 4 位），
//       编辑入口为输入栏 /set-key <KEY> <VALUE>（写入 $AIRY_HOME/config/secrets.env，
//       chmod 600，llm_d 热加载）；
//   (b) 宿主机实时信息节：架构（uname）、操作系统、内存总量/可用、CPU 核数、
//       GPU/加速器（nvidia-smi / rocm-smi / /dev/dri 探测）、TUI 主题模式。
//       数据采集在 Rust 内完成（std::process::Command + /proc），失败显示占位；
//       探测结果经 OnceLock 缓存（面板每帧渲染，不反复拉起子进程）。

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph},
    Frame,
};

use crate::app::App;
use crate::models_cfg;
use crate::secrets;
use crate::style;

pub(crate) use super::config_host::host_info;

/// 分节标题：主色竖条 + 加粗标题，替代旧式装饰横线。
fn section(title: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled("  ▍ ", Style::default().fg(style::primary())),
        Span::styled(
            title.to_string(),
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ),
    ])
}

/// Render the config panel.
pub fn render(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(style::border()))
        .title(Span::styled(
            " 配置 ",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ));

    let model_display = if app.model.is_empty() {
        "默认（由网关 / llm_d 自动回落）".to_string()
    } else {
        app.model.clone()
    };

    let mut lines: Vec<Line> = vec![
        Line::raw(""),
        Line::from(vec![
            Span::styled("  当前模型  ", Style::default().fg(style::faint())),
            Span::styled(
                model_display,
                Style::default()
                    .fg(style::accent())
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::raw(""),
        Line::from(Span::styled(
            "  切换模型：/model <模型名>（写回 $AIRY_HOME/config/model.yaml 的 default_model）",
            Style::default().fg(style::dim()),
        )),
        Line::from(Span::styled(
            "  配置向导：/hiairy（重开 5 步向导，可随时修改模型与双思考）",
            Style::default().fg(style::dim()),
        )),
    ];

    // (0) 可执行动作：与 Enter 分发共用 cfg_actions()，避免「看到的那一行」
    //     与「按下执行的那一行」各写一份而错位。
    lines.extend(action_lines(app));

    // (a) 模型连接表（v2：最多 3 个，与 secrets.env MODEL_N_API_KEY 对应）
    lines.extend(model_table_lines());
    // (b) 双思考系统
    lines.extend(think_section_lines());
    // (c) 模型 API Key 便捷配置节
    lines.extend(api_key_lines());
    // (d) 宿主机实时信息节
    lines.push(Line::raw(""));
    lines.push(section("宿主机实时信息"));
    lines.extend(host_env_lines());

    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((app.cfg_scroll, 0)),
        area,
    );
}

/// 可执行动作节：↑↓ 移动选中，Enter 执行（写回 model.yaml / 切主题 / 预填 Key）。
///
/// 面板本是只读展示——模型、双思考、Key 的修改原先只能靠记忆输入斜杠命令。
/// 这里把可执行项显式列出，CLI 与 TUI 两条入口落到同一写回路径。
fn action_lines(app: &App) -> Vec<Line<'static>> {
    let acts = crate::app::cfg_actions();
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::raw(""));
    lines.push(section("可执行动作"));
    if acts.is_empty() {
        lines.push(Line::from(Span::styled(
            "  当前没有可执行动作（先配置模型）",
            Style::default().fg(style::faint()),
        )));
        return lines;
    }
    let sel = app.cfg_sel.min(acts.len() - 1);
    for (i, act) in acts.iter().enumerate() {
        let picked = i == sel;
        let mut style = Style::default().fg(if picked {
            style::accent()
        } else {
            style::text()
        });
        if picked {
            style = style.add_modifier(Modifier::BOLD);
        }
        lines.push(Line::from(vec![
            Span::styled(
                if picked { "  ▸ " } else { "    " },
                Style::default().fg(style::faint()),
            ),
            Span::styled(act.label(), style),
        ]));
    }
    lines.push(Line::from(Span::styled(
        "  ↑↓ 选择 · Enter 执行 · PgUp/PgDn 翻阅",
        Style::default().fg(style::dim()),
    )));
    lines
}

/// 模型连接表（读 model.yaml v2 表格，展示每行模型的关键字段与 Key 状态）。
fn model_table_lines() -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::raw(""));
    lines.push(section("模型连接表"));

    let m = models_cfg::read_model_yaml();
    let pairs = secrets::read_all();
    if m.rows.is_empty() {
        lines.push(Line::from(Span::styled(
            "  未配置模型（/hiairy 打开配置向导）",
            Style::default().fg(style::faint()),
        )));
        return lines;
    }

    for (i, r) in m.rows.iter().enumerate() {
        let mode_zh = match r.mode.as_str() {
            "local" => "本地",
            _ => "API",
        };
        let fmt_zh = match r.api_format.as_str() {
            "messages" => "Anthropic Messages",
            "local" => "本地推理",
            "chat" => "OpenAI 兼容",
            // 兼容旧配置里未迁移的写法，避免显示误标
            "anthropic" => "Anthropic Messages",
            _ => "OpenAI 兼容",
        };
        let key_set = if r.api_key_env.is_empty() {
            "本地免 Key".to_string()
        } else {
            match pairs
                .iter()
                .find(|(k, v)| k == &r.api_key_env && !v.is_empty())
            {
                Some((k, v)) => format!("{} · {}", k, secrets::mask(v)),
                None => format!("{} · 未配置", r.api_key_env),
            }
        };
        let (dot, dot_color) = if r.api_key_env.is_empty() || key_set.contains("未配置") {
            ("○", style::faint())
        } else {
            ("●", style::success())
        };
        let key_color = if key_set.contains("未配置") {
            style::warning()
        } else {
            style::success()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  [{}] ", i + 1), Style::default().fg(style::dim())),
            Span::styled(
                dot,
                Style::default().fg(dot_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {} ", r.name),
                Style::default()
                    .fg(style::text())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(mode_zh, Style::default().fg(style::primary())),
            Span::styled(" · ", Style::default().fg(style::faint())),
            Span::styled(fmt_zh, Style::default().fg(style::dim())),
            Span::styled(" · ", Style::default().fg(style::faint())),
            Span::styled(key_set, Style::default().fg(key_color)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("       ", Style::default()),
            Span::styled("ID: ", Style::default().fg(style::faint())),
            Span::styled(r.model_id.clone(), Style::default().fg(style::text())),
            Span::styled("   ·   ", Style::default().fg(style::faint())),
            Span::styled("URL: ", Style::default().fg(style::faint())),
            Span::styled(r.base_url.clone(), Style::default().fg(style::dim())),
        ]));
    }
    lines
}

/// 双思考系统配置展示（think 段）。
fn think_section_lines() -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    let m = models_cfg::read_model_yaml();
    let (enabled, slow, fast, prof) = match &m.think {
        Some(t) => (
            t.enabled.unwrap_or(true),
            t.slow_model.clone(),
            t.fast_model.clone(),
            t.prof_model.clone(),
        ),
        None => (true, String::new(), String::new(), String::new()),
    };
    let d = if m.default_model.is_empty() {
        "默认模型".to_string()
    } else {
        m.default_model.clone()
    };
    let (st, sc) = if enabled {
        ("开启", style::success())
    } else {
        ("关闭", style::faint())
    };
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("  ▍ ", Style::default().fg(style::primary())),
        Span::styled(
            "双思考系统",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  [{}]", st),
            Style::default().fg(sc).add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  慢思考 t2    ", Style::default().fg(style::faint())),
        Span::styled(
            if slow.is_empty() { d.clone() } else { slow },
            Style::default().fg(style::text()),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  快思考 t1-f  ", Style::default().fg(style::faint())),
        Span::styled(
            if fast.is_empty() { d.clone() } else { fast },
            Style::default().fg(style::text()),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("  专业思考 t1-p ", Style::default().fg(style::faint())),
        Span::styled(
            if prof.is_empty() { d } else { prof },
            Style::default().fg(style::text()),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        "  修改：/hiairy 向导步骤 5",
        Style::default().fg(style::dim()),
    )));
    lines
}

/// 模型 API Key 便捷配置节：列出 secrets.env 中已知 Key（值脱敏后 4 位），
/// 提供 /set-key 编辑入口提示（写入 secrets.env，chmod 600，llm_d 热加载）。
fn api_key_lines() -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::raw(""));
    lines.push(section("模型 API Key"));

    let path = secrets::secrets_path();
    let pairs = secrets::read_all();
    let configured = secrets::KNOWN_KEYS
        .iter()
        .filter(|(k, _)| pairs.iter().any(|(pk, v)| pk == k && !v.is_empty()))
        .count();

    lines.push(Line::from(vec![
        Span::styled("  文件  ", Style::default().fg(style::faint())),
        Span::styled(
            path.display().to_string(),
            Style::default().fg(style::text()),
        ),
        Span::styled(
            format!("   已配置 {}/{}", configured, secrets::KNOWN_KEYS.len()),
            Style::default().fg(if configured > 0 {
                style::success()
            } else {
                style::dim()
            }),
        ),
    ]));

    for (key, label) in secrets::KNOWN_KEYS {
        let value = pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let (dot, dot_color, status) = if value.is_empty() {
            ("○", style::faint(), "未配置".to_string())
        } else {
            (
                "●",
                style::success(),
                format!("已配置 {}", secrets::mask(&value)),
            )
        };
        lines.push(Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                dot,
                Style::default().fg(dot_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default()),
            Span::styled(key, Style::default().fg(style::text())),
            Span::styled(
                format!("（{}）", label),
                Style::default().fg(style::faint()),
            ),
            Span::styled("  ", Style::default()),
            Span::styled(
                status,
                Style::default().fg(if value.is_empty() {
                    style::faint()
                } else {
                    style::accent()
                }),
            ),
        ]));
    }

    // 未列入已知清单的自定义 Key（secrets.env 中存在但 KNOWN_KEYS 未覆盖）
    let extra: Vec<&str> = pairs
        .iter()
        .filter(|(k, v)| {
            !v.is_empty()
                && !secrets::KNOWN_KEYS.iter().any(|(nk, _)| nk == k)
                && k.to_ascii_uppercase().contains("API_KEY")
        })
        .map(|(k, _)| k.as_str())
        .collect();
    if !extra.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("  其他  ", Style::default().fg(style::faint())),
            Span::styled(extra.join(" / "), Style::default().fg(style::dim())),
        ]));
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("  编辑  ", Style::default().fg(style::faint())),
        Span::styled(
            "/set-key <KEY> <VALUE>",
            Style::default()
                .fg(style::primary())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "   ·  写回 secrets.env（chmod 600，llm_d 热加载，无需重启）",
            Style::default().fg(style::dim()),
        ),
    ]));
    lines
}

/// 宿主机硬件配置与环境展示（架构/OS/CPU/内存/GPU/主题）。
///
/// 数据采集在 Rust 内完成：`uname`（架构/内核）与 `nvidia-smi`/`rocm-smi`
/// 经 std::process::Command 拉起，内存/CPU 读 /proc；任一探测失败显示占位
/// （n/a / 无 / 未探测），绝不阻塞渲染。结果经 OnceLock 缓存——面板每帧
/// 渲染，避免反复拉起子进程造成卡顿。
fn host_env_lines() -> Vec<Line<'static>> {
    let h = host_info();
    let theme_mode = match style::ThemeMode::current() {
        style::ThemeMode::Dark => "深色（Dark）",
        style::ThemeMode::Light => "浅色（Light）",
        style::ThemeMode::Contrast => "高对比（Contrast）",
    };
    let home = std::env::var("AIRY_HOME").unwrap_or_else(|_| "未设置".to_string());

    vec![
        Line::raw(""),
        section("宿主机信息"),
        Line::from(vec![
            Span::styled("  架构      ", Style::default().fg(style::faint())),
            Span::styled(h.arch.clone(), Style::default().fg(style::text())),
            Span::styled("    操作系统  ", Style::default().fg(style::faint())),
            Span::styled(h.os.clone(), Style::default().fg(style::text())),
        ]),
        Line::from(vec![
            Span::styled("  CPU       ", Style::default().fg(style::faint())),
            Span::styled(
                format!("{}（{} 逻辑核）", h.cpu_model, h.cpu_cores),
                Style::default().fg(style::text()),
            ),
        ]),
        Line::from(vec![
            Span::styled("  内存      ", Style::default().fg(style::faint())),
            Span::styled(
                format!("总量 {} · 可用 {}", h.mem_total, h.mem_avail),
                Style::default().fg(style::text()),
            ),
        ]),
        Line::from(vec![
            Span::styled("  GPU/加速器", Style::default().fg(style::faint())),
            Span::styled(h.gpu.clone(), Style::default().fg(style::text())),
        ]),
        Line::from(vec![
            Span::styled("  主题模式  ", Style::default().fg(style::faint())),
            Span::styled(
                theme_mode,
                Style::default()
                    .fg(style::primary())
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("  AIRY_HOME ", Style::default().fg(style::faint())),
            Span::styled(home, Style::default().fg(style::text())),
        ]),
    ]
}


