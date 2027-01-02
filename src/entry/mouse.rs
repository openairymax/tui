// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use crossterm::event;
use log::{info, warn};
use ratatui::prelude::Rect;

use crate::app::{ActivePanel, App};
use crate::{engine, present};

/// 左键点击分派（X5-07/11）：按上一帧落格快照定区，区分内再解析。
///
/// 审批条：点中决议段即决议，与键盘 y/a/n 共用动作表；点标题行只聚焦，
/// 防止误触决定放行。主区只聚焦（对话正文/面板列表），输入栏取回光标。
pub(super) fn click(app: &mut App, m: event::MouseEvent) {
    let col = m.column;
    let row = m.row;
    app.sync_focus();
    match app.shell.hit(col, row) {
        Some(engine::hit::Target::Approval) => {
            let area = app.shell.approval.map(|a| Rect::new(a.x, a.y, a.w, a.h));
            match area.and_then(|r| present::overlay::approval_pick(r, col, row)) {
                Some(0) => app.apply_action(engine::action::Action::Allow),
                Some(1) => app.apply_action(engine::action::Action::AllowAlways),
                Some(_) => app.apply_action(engine::action::Action::Deny),
                None => app.focus_approval(),
            }
        }
        Some(engine::hit::Target::Input) => app.focus_input(),
        Some(engine::hit::Target::Main) => {
            // 看板表格点击（X3-04c）：命中行即选中，与键盘导航同一动作；
            // 未命中表格仍回落到「聚焦主区」的既有行为。
            if app.active_panel == ActivePanel::Board && crate::panels::board::click(app, m) {
                app.focus_main();
            } else {
                main_click(app, col, row);
            }
        }
        _ => {}
    }
}

/// 正文单击（X5-11b/11a）：链接优先，其次翻工具卡，其余把焦点移到正文。
/// 落格来自上一帧渲染（present 每帧先清空）；未开启鼠标捕获或处在会话/
/// 焦点视图时没有正文落格，回到焦点切换这一既有行为。
fn main_click(app: &mut App, col: u16, row: u16) {
    let plain = !app.transcript_open
        && app.active_panel == ActivePanel::Chat
        && !app.wizard.active
        && app.focus_msg.is_none();
    let Some(sel) = app.sel_area.filter(|_| plain) else {
        app.focus_main();
        return;
    };
    if !sel.contains(col, row) {
        app.focus_main();
        return;
    }
    let rel_row = row - sel.y;
    let rel_col = col - sel.x;
    if let Some(url) = engine::url::find(&app.link_rows, rel_row, rel_col) {
        let url = url.to_string();
        match engine::url::open(&url) {
            Ok(()) => app.toast(format!("已在浏览器打开 {url}")),
            Err(e) => {
                warn!("打开链接失败 {url}: {e}");
                app.toast(format!("无法打开链接：{e}"));
            }
        }
        return;
    }
    if let Some((_, _, id)) = app
        .card_rows
        .iter()
        .find(|(a, b, _)| rel_row >= *a && rel_row < *b)
    {
        let id = *id;
        app.toggle_card(id);
        return;
    }
    app.focus_main();
}

/// 鼠标坐标 → 正文区相对点（X5-10a）：越界按边界钳位，拖出视口不丢选区。
fn sel_point(app: &App, col: u16, row: u16) -> Option<engine::select::Point> {
    let sel = app.sel_area?;
    if sel.w == 0 || sel.h == 0 {
        return None;
    }
    let r = row.saturating_sub(sel.y).min(sel.h - 1);
    let c = col.saturating_sub(sel.x).min(sel.w - 1);
    Some(engine::select::Point::new(r, c))
}

/// 按下即建锚点，仅限对话正文（会话视图/看板/向导不参与文本拖选）。
pub(super) fn sel_begin(app: &mut App, col: u16, row: u16) {
    if app.transcript_open || app.active_panel != ActivePanel::Chat || app.wizard.active {
        return;
    }
    if app.shell.hit(col, row) != Some(engine::hit::Target::Main) {
        return;
    }
    if let Some(p) = sel_point(app, col, row) {
        app.select.begin(p);
    }
}

pub(super) fn sel_drag(app: &mut App, col: u16, row: u16) {
    if !app.select.active() {
        return;
    }
    if let Some(p) = sel_point(app, col, row) {
        app.select.drag(p);
    }
}

/// 抬起收尾（X5-10b）：有实际位移才复制。文本取自本帧可见行快照，
/// OSC 52 由终端转交系统剪贴板；失败只提示，不打断会话。
pub(super) fn sel_finish(app: &mut App) {
    if !app.select.active() {
        return;
    }
    let points = app.select.points();
    let moved = app.select.moved();
    app.select.clear();
    if !moved {
        return;
    }
    let Some((a, b)) = points else {
        return;
    };
    let text = engine::select::text_between(&app.sel_lines, a, b);
    if text.trim().is_empty() || !engine::clip::copy_on_select() {
        return;
    }
    match engine::clip::copy(&text) {
        Ok(()) => {
            let n = text.chars().count();
            info!("拖选复制 {} 字符（OSC 52）", n);
            app.toast(format!("已复制 {n} 字符到系统剪贴板"));
        }
        Err(e) => {
            warn!("OSC 52 复制失败：{e}");
            app.toast(format!("复制失败：{e}"));
        }
    }
}

