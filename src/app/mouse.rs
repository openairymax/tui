// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 鼠标语义（0.1.21 X5-07c）：细粒度命中表 → 应用动作。
//
// 职责边界：本单元只消费渲染期登记的命中表，不反推布局、不持坐标常量，
// 也不接触终端能力（捕获开关与事件读取在 entry，几何算术在 engine::hit）。
// 因此「点哪儿会怎样」可脱终端单测。

use super::*;
use crate::engine::hit::{self, Area, Zone};

/// 左键按下在细粒度命中表上的结果（X5-07c）：决定入口后续走点击/拖选
/// 还是轨道拖动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Press {
    /// 未命中细粒度控件：沿用外壳分区点击与文本拖选。
    Pass,
    /// 命中会话 tab：已按索引切换，不再进入拖选。
    Tab,
    /// 命中滚动轨道：已按行定位并进入轨道拖动。
    Track,
}

impl App {
    /// 左键按下。命中会话 tab 即切换；命中滚动轨道则按行定位并进入轨道
    /// 拖动态；其余交回入口的点击/拖选路径（那多半是用户在选取文本）。
    pub(crate) fn mouse_press(&mut self, col: u16, row: u16) -> Press {
        let Some(hit) = self.hits.hit(col, row).copied() else {
            return Press::Pass;
        };
        match hit.zone {
            Zone::Tab { n } => {
                self.switch_tab(n);
                Press::Tab
            }
            Zone::Scroll { total, viewport } => {
                self.scroll_to_row(row, hit.rect, total, viewport);
                Press::Track
            }
        }
    }

    /// 左键拖动处于轨道拖动态：语义与点击同源，纵向位置直接决定距顶偏移，
    /// 指针即滑块；横向离开轨道仍按行生效。
    pub(crate) fn mouse_drag(&mut self, row: u16) {
        let Some(hit) = self.hits.scroll().copied() else {
            return;
        };
        if let Zone::Scroll { total, viewport } = hit.zone {
            self.scroll_to_row(row, hit.rect, total, viewport);
        }
    }

    /// 轨道定位。`scroll_offset` 是「距底部向上滚的行数」，故取补；上界按
    /// 本帧内容量钳位，避免越界偏移在下一帧被视口反向修正时抖动。
    fn scroll_to_row(&mut self, row: u16, track: Area, total: usize, viewport: usize) {
        let max = total.saturating_sub(viewport);
        let from_top = hit::offset_at(row, track, total, viewport);
        self.scroll_offset = max.saturating_sub(from_top).min(u16::MAX as usize) as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(tag: &str) -> (crate::test_env::Home, App) {
        let home = crate::test_env::Home::new(tag);
        (home, App::new("agents/main.agent.yaml"))
    }

    fn track() -> Area {
        Area::new(40, 2, 1, 10)
    }

    #[test]
    fn press_on_tab_switches_session() {
        let (_h, mut a) = app("mouse-tab");
        a.new_session_tab();
        assert_eq!(a.current_tab_index(), 1);
        a.hits.push(Zone::Tab { n: 1 }, Area::new(0, 0, 12, 1));
        assert_eq!(a.mouse_press(3, 0), Press::Tab, "tab 点击不进入拖动");
        assert_eq!(a.current_tab_index(), 0, "应切回主会话");
    }

    #[test]
    fn press_on_track_positions_the_view() {
        let (_h, mut a) = app("mouse-track");
        a.hits.push(
            Zone::Scroll {
                total: 100,
                viewport: 10,
            },
            track(),
        );
        assert_eq!(a.mouse_press(40, 2), Press::Track, "轨道命中应抓住拖动");
        assert_eq!(a.scroll_offset, 90, "首行 = 顶部 = 距底 90 行");
        assert_eq!(a.mouse_press(40, 11), Press::Track);
        assert_eq!(a.scroll_offset, 0, "末行 = 贴底");
    }

    #[test]
    fn drag_follows_the_row_only() {
        let (_h, mut a) = app("mouse-drag");
        a.hits.push(
            Zone::Scroll {
                total: 100,
                viewport: 10,
            },
            track(),
        );
        a.mouse_drag(6);
        assert_eq!(a.scroll_offset, 50, "第 5 行 = 一半偏移");
    }

    #[test]
    fn press_without_hit_is_inert() {
        let (_h, mut a) = app("mouse-miss");
        a.scroll_offset = 7;
        assert_eq!(a.mouse_press(5, 5), Press::Pass);
        assert_eq!(a.scroll_offset, 7, "未命中不得改动滚动位置");
    }
}
