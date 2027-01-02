// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use crossterm::event::{self, KeyEvent};

use crate::app::{ActivePanel, App};

pub(super) fn up(app: &mut App, key: KeyEvent) {
    // F6/F7 面板：↑ 移动选中光标（循环）；F3 日志面板滚动；
    // 思考链/焦点视图滚动；其余场景滚对话/浏览历史
    if app.active_panel == ActivePanel::Board {
        // 看板：按键经 table 组件折算（X3-04c），选中序与渲染同源
        crate::panels::board::nav(app, key);
    } else if app.active_panel == ActivePanel::Events {
        app.events_cursor_up();
    } else if app.active_panel == ActivePanel::Logs {
        app.logs_scroll_older();
    } else if app.active_panel == ActivePanel::Think {
        app.think_scroll_up();
    } else if app.active_panel == ActivePanel::Focus {
        app.focus_scroll_up();
    } else if app.active_panel == ActivePanel::Health {
        app.health_scroll_up();
    } else if app.active_panel == ActivePanel::Evolution {
        app.evo_scroll_up();
    } else if app.active_panel == ActivePanel::Trace {
        app.trace_up();
    } else if app.active_panel == ActivePanel::BackendLog {
        app.dlog_up();
    } else if app.active_panel == ActivePanel::SelfHost {
        app.sh_scroll_up();
    } else if app.active_panel == ActivePanel::Config {
        app.cfg_sel_up();
    } else if key.modifiers.contains(event::KeyModifiers::ALT) {
        app.history_prev();
    } else {
        app.scroll_up();
    }
}

pub(super) fn down(app: &mut App, key: KeyEvent) {
    if app.active_panel == ActivePanel::Board {
        // 看板：按键经 table 组件折算（X3-04c），选中序与渲染同源
        crate::panels::board::nav(app, key);
    } else if app.active_panel == ActivePanel::Events {
        app.events_cursor_down();
    } else if app.active_panel == ActivePanel::Logs {
        app.logs_scroll_newer();
    } else if app.active_panel == ActivePanel::Think {
        app.think_scroll_down();
    } else if app.active_panel == ActivePanel::Focus {
        app.focus_scroll_down();
    } else if app.active_panel == ActivePanel::Health {
        app.health_scroll_down();
    } else if app.active_panel == ActivePanel::Evolution {
        app.evo_scroll_down();
    } else if app.active_panel == ActivePanel::Trace {
        app.trace_down();
    } else if app.active_panel == ActivePanel::BackendLog {
        app.dlog_down();
    } else if app.active_panel == ActivePanel::SelfHost {
        app.sh_scroll_down();
    } else if app.active_panel == ActivePanel::Config {
        app.cfg_sel_down();
    } else if key.modifiers.contains(event::KeyModifiers::ALT) {
        app.history_next();
    } else {
        app.scroll_down();
    }
}

pub(super) fn pgup(app: &mut App, _key: KeyEvent) {
    // PgUp：IME 拼音态翻上一页（微信式）；记忆面板翻记录窗口；
    // 思考链/焦点视图翻页；否则滚动上翻
    if app.ime_visible() {
        app.ime_page_flip(-1);
    } else if app.active_panel == ActivePanel::Memory {
        app.memory_page_up();
    } else if app.active_panel == ActivePanel::Think {
        app.think_page_up();
    } else if app.active_panel == ActivePanel::Focus {
        app.focus_page_up();
    } else if app.active_panel == ActivePanel::Health {
        app.health_page_up();
    } else if app.active_panel == ActivePanel::Evolution {
        app.evo_page_up();
    } else if app.active_panel == ActivePanel::Trace {
        app.trace_pgup();
    } else if app.active_panel == ActivePanel::BackendLog {
        app.dlog_pgup();
    } else if app.active_panel == ActivePanel::SelfHost {
        app.sh_page_up();
    } else if app.active_panel == ActivePanel::Config {
        app.cfg_scroll_up();
    } else if app.active_panel == ActivePanel::Plugins {
        app.plugins_pgup();
    } else {
        app.scroll_page_up();
    }
}

pub(super) fn pgdn(app: &mut App, _key: KeyEvent) {
    // PgDn：IME 拼音态翻下一页（微信式）；记忆面板翻记录窗口；
    // 思考链/焦点视图翻页；否则滚动下翻
    if app.ime_visible() {
        app.ime_page_flip(1);
    } else if app.active_panel == ActivePanel::Memory {
        app.memory_page_down();
    } else if app.active_panel == ActivePanel::Think {
        app.think_page_down();
    } else if app.active_panel == ActivePanel::Focus {
        app.focus_page_down();
    } else if app.active_panel == ActivePanel::Health {
        app.health_page_down();
    } else if app.active_panel == ActivePanel::Evolution {
        app.evo_page_down();
    } else if app.active_panel == ActivePanel::Trace {
        app.trace_pgdn();
    } else if app.active_panel == ActivePanel::BackendLog {
        app.dlog_pgdn();
    } else if app.active_panel == ActivePanel::SelfHost {
        app.sh_page_down();
    } else if app.active_panel == ActivePanel::Config {
        app.cfg_scroll_down();
    } else if app.active_panel == ActivePanel::Plugins {
        app.plugins_pgdn();
    } else {
        app.scroll_page_down();
    }
}
