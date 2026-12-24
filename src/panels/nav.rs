// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 面板页脚导航提示（缺口⑤）：观测三面板（SelfHost/Evolution/Trace）此前只能
// 靠记忆斜杠命令打开，键位不可发现。页脚单点定义 F 键互达提示，共用一份
// 文案——键位增删只改这里，不逐面板同步。0.1.21：F10 改为模型自托管（含
// 原健康面板摘要），独立健康页保留 /health。

use ratatui::{style::Style, text::Span};

use crate::style;

/// 观测面板间互达的一行提示（追加到各面板页脚）。
pub fn observe_hint() -> Span<'static> {
    Span::styled(
        "  F10 自托管 · F11 演化 · F12 轨迹 · F9 后端日志 · /health 健康",
        Style::default().fg(style::faint()),
    )
}
