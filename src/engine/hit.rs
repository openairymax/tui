// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// L2 命中层（0.1.21 IS-16）：把「终端坐标 → 语义目标」从渲染代码里抽出为
// 纯数据 + 纯函数。渲染每帧把可交互区域登记进 `HitMap`，鼠标事件只查表，
// 不再在事件侧反推布局；坐标算术可脱离终端直接单测。
//
// 登记顺序即叠放顺序：后登记者覆盖先登记者（渲染自上而下，浮层后画）。
// 命中表每帧在渲染起点清空，已消失的控件不会继续响应。

use ratatui::layout::Rect;

/// 可交互目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Zone {
    /// 会话 tab：`n` 为 1 基序号，与 Alt+N 同一索引域。
    Tab { n: usize },
    /// 滚动轨道：`total` 为内容总行数，`viewport` 为当前视口行数，
    /// 二者与渲染同帧取值，点击按纵向比例换算成距顶偏移。
    Scroll { total: usize, viewport: usize },
    /// 可点链接：`url` 已在登记期通过协议与分隔符校验，点击即交给系统
    /// 默认处理器（见 `engine::openurl`）。
    Link { url: String },
    /// 审批决议按钮（IS-35）：与 y/a/n 键同源，点击即提交同一决议，
    /// 无需切屏即可在流内裁决。
    Approve { decision: Decision },
}

/// 工具审批的三档决议。取值词与 `tool.approve` 及键盘路径共用一处，
/// 避免出现「点按钮允许」与「按 y 允许」提交不同文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// 允许本次调用
    Allow,
    /// 本会话内始终允许该工具
    Always,
    /// 拒绝本次调用
    Deny,
}

impl Decision {
    /// 提交给审批接口的决议词（唯一取值来源）。
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }
}

/// 一条登记：目标及其在帧内的矩形。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) zone: Zone,
    pub(crate) rect: Rect,
}

/// 一帧的命中表。
#[derive(Debug, Default, Clone)]
pub(crate) struct HitMap {
    hits: Vec<Hit>,
}

impl HitMap {
    pub(crate) fn new() -> Self {
        Self { hits: Vec::new() }
    }

    /// 帧起点清空：命中表只描述当前帧可见的控件。
    pub(crate) fn clear(&mut self) {
        self.hits.clear();
    }

    /// 登记一个可交互区域。零宽/零高矩形（被裁掉、不可见）不登记。
    pub(crate) fn push(&mut self, zone: Zone, rect: Rect) {
        if rect.width > 0 && rect.height > 0 {
            self.hits.push(Hit { zone, rect });
        }
    }

    /// 命中查询：自上而下取第一个覆盖该坐标的登记。
    pub(crate) fn hit(&self, x: u16, y: u16) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| inside(h.rect, x, y))
    }

    /// 当前帧的滚动轨道。对话区与焦点视图互斥渲染，故至多一条。
    pub(crate) fn scroll(&self) -> Option<&Hit> {
        self.hits
            .iter()
            .find(|h| matches!(h.zone, Zone::Scroll { .. }))
    }
}

/// 坐标是否落在矩形内（右边界与下边界开区间）。
pub(crate) fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

/// 轨道内纵坐标 → 距顶偏移（行）：首行映射到顶部，末行映射到最大偏移。
///
/// 轨道只有一行（内容未超出视口，或终端过矮）时没有可分辨的映射，
/// 一律回报顶部——此时本就不该有可滚内容。
pub(crate) fn offset_at(y: u16, track: Rect, total: usize, viewport: usize) -> usize {
    let max = total.saturating_sub(viewport);
    let span = track.height.saturating_sub(1);
    if max == 0 || span == 0 {
        return 0;
    }
    let dy = y.saturating_sub(track.y).min(span) as usize;
    max * dy / span as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn inside_uses_open_right_and_bottom_edges() {
        let r = rect(2, 3, 4, 2);
        assert!(!inside(r, 1, 3), "左边界外");
        assert!(inside(r, 2, 3), "左上角在内");
        assert!(inside(r, 5, 4), "右下角最后一格在内");
        assert!(!inside(r, 6, 4), "右边界为开区间");
        assert!(!inside(r, 5, 5), "下边界为开区间");
    }

    #[test]
    fn zero_sized_registrations_are_dropped() {
        let mut map = HitMap::new();
        map.push(Zone::Tab { n: 1 }, rect(0, 0, 0, 1));
        map.push(Zone::Tab { n: 2 }, rect(0, 0, 3, 0));
        assert!(map.hit(0, 0).is_none(), "不可见矩形不登记");
    }

    #[test]
    fn later_registrations_win_the_overlap() {
        let mut map = HitMap::new();
        map.push(Zone::Tab { n: 1 }, rect(0, 0, 10, 1));
        map.push(Zone::Scroll { total: 9, viewport: 3 }, rect(9, 0, 1, 5));
        assert_eq!(map.hit(9, 0).map(|h| h.zone.clone()), Some(Zone::Scroll { total: 9, viewport: 3 }));
        assert_eq!(map.hit(0, 0).map(|h| h.zone.clone()), Some(Zone::Tab { n: 1 }));
    }

    #[test]
    fn clear_drops_every_registration() {
        let mut map = HitMap::new();
        map.push(Zone::Tab { n: 1 }, rect(0, 0, 4, 1));
        assert!(map.hit(1, 0).is_some());
        map.clear();
        assert!(map.hit(1, 0).is_none(), "帧起点清空后旧控件不再响应");
        assert!(map.scroll().is_none());
    }

    #[test]
    fn scroll_track_is_reachable_without_hitting_tabs() {
        let mut map = HitMap::new();
        map.push(Zone::Tab { n: 1 }, rect(0, 0, 8, 1));
        map.push(Zone::Scroll { total: 40, viewport: 10 }, rect(20, 1, 1, 9));
        assert!(map.hit(0, 0).is_some_and(|h| matches!(h.zone, Zone::Tab { .. })));
        assert!(map.scroll().is_some_and(|h| h.rect.x == 20 && h.rect.height == 9));
    }

    #[test]
    fn track_edges_map_to_top_and_bottom() {
        let track = rect(19, 2, 1, 10);
        assert_eq!(offset_at(2, track, 100, 10), 0, "首行即顶部");
        assert_eq!(offset_at(11, track, 100, 10), 90, "末行即最大偏移");
        assert_eq!(offset_at(6, track, 100, 10), 40, "中间行按比例");
    }

    #[test]
    fn track_rows_outside_the_bar_are_clamped() {
        let track = rect(19, 2, 1, 10);
        assert_eq!(offset_at(0, track, 100, 10), 0, "上方越界钳到顶部");
        assert_eq!(offset_at(200, track, 100, 10), 90, "下方越界钳到最大偏移");
    }

    #[test]
    fn unclipped_content_has_no_offset() {
        let track = rect(19, 2, 1, 10);
        assert_eq!(offset_at(11, track, 8, 10), 0, "内容未超出视口");
        assert_eq!(offset_at(11, track, 10, 10), 0, "内容恰满视口");
        assert_eq!(offset_at(11, rect(19, 2, 1, 1), 100, 10), 0, "单行轨道无可分辨映射");
    }
}
