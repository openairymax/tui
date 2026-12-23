// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 命中测试（0.1.21 X5-07）。渲染每帧把实际落格的区域写入外壳快照，鼠标
// 事件按同一份事实反查目标，避免「渲染一套几何、命中共另一套几何」的漂移。
//
// 纯数据：不读终端、不引用 ratatui 的 Rect（由呈现层折算为 Area）。

/// 屏幕矩形（左上原点，列宽行高）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Area {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Area {
    pub(crate) fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    /// 点是否落在区域内（右/下边界开区间）。
    pub(crate) fn contains(&self, col: u16, row: u16) -> bool {
        self.w > 0
            && self.h > 0
            && col >= self.x
            && col < self.x.saturating_add(self.w)
            && row >= self.y
            && row < self.y.saturating_add(self.h)
    }
}

/// 外壳几何快照：渲染每帧回写，命中测试只读。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Shell {
    pub main: Area,
    pub approval: Option<Area>,
    pub input: Area,
    pub shortcuts: Area,
}

/// 命中目标：指向控件类别，不绑定具体面板。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Main,
    Approval,
    Input,
    Shortcuts,
}

impl Shell {
    /// 按 z 序裁决命中（X5-07b）：审批条覆盖主区之上，先于主区判定；
    /// 输入栏与快捷键条是独立分区，不存在重叠，仍显式排序以便未来叠层。
    pub(crate) fn hit(&self, col: u16, row: u16) -> Option<Target> {
        if let Some(a) = self.approval {
            if a.contains(col, row) {
                return Some(Target::Approval);
            }
        }
        if self.input.contains(col, row) {
            return Some(Target::Input);
        }
        if self.shortcuts.contains(col, row) {
            return Some(Target::Shortcuts);
        }
        if self.main.contains(col, row) {
            return Some(Target::Main);
        }
        None
    }
}

/// 细粒度可交互目标（0.1.21 X5-07c）：外壳分区之内仍可再分的控件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Zone {
    /// 会话 tab：`n` 为 1 基序号，与 Alt+N 同一索引域。
    Tab { n: usize },
    /// 滚动轨道：`total` 为内容总行数，`viewport` 为当前视口行数；二者与
    /// 渲染同帧取值，点击按纵向比例换算成距顶偏移。
    Scroll { total: usize, viewport: usize },
}

/// 一条细粒度登记：目标及其在帧内的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) zone: Zone,
    pub(crate) rect: Area,
}

/// 一帧的细粒度命中表（X5-07c）：渲染每帧重建，事件侧只查表。
///
/// 与 [`Shell`] 同生命周期：帧起点清空，早退路径不残留旧几何。登记顺序即
/// 叠放顺序，后登记者优先（后画的控件在上层）。
#[derive(Debug, Default, Clone)]
pub(crate) struct HitMap {
    hits: Vec<Hit>,
}

impl HitMap {
    /// 帧起点清空：命中表只描述当前帧可见控件。
    pub(crate) fn clear(&mut self) {
        self.hits.clear();
    }

    /// 登记可交互区域；零宽/零高（被裁掉不可见）不登记。
    pub(crate) fn push(&mut self, zone: Zone, rect: Area) {
        if rect.w > 0 && rect.h > 0 {
            self.hits.push(Hit { zone, rect });
        }
    }

    /// 命中查询：自上而下取第一个覆盖该坐标的登记。
    pub(crate) fn hit(&self, col: u16, row: u16) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| h.rect.contains(col, row))
    }

    /// 当前帧的滚动轨道：对话区与焦点视图互斥渲染，至多一条。
    pub(crate) fn scroll(&self) -> Option<&Hit> {
        self.hits
            .iter()
            .find(|h| matches!(h.zone, Zone::Scroll { .. }))
    }
}

/// 轨道内纵坐标 → 距顶偏移（行）：首行映射顶部，末行映射最大偏移。
///
/// 轨道仅一行（无溢出内容或终端过矮）时没有可分辨映射，一律回报顶部。
pub(crate) fn offset_at(row: u16, track: Area, total: usize, viewport: usize) -> usize {
    let max = total.saturating_sub(viewport);
    let span = track.h.saturating_sub(1);
    if max == 0 || span == 0 {
        return 0;
    }
    let dy = row.saturating_sub(track.y).min(span) as usize;
    max * dy / span as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> Shell {
        Shell {
            main: Area::new(0, 1, 80, 20),
            approval: Some(Area::new(0, 21, 80, 2)),
            input: Area::new(0, 23, 80, 1),
            shortcuts: Area::new(0, 24, 80, 1),
        }
    }

    #[test]
    fn regions_hit_their_own_targets() {
        let s = shell();
        assert_eq!(s.hit(10, 5), Some(Target::Main));
        assert_eq!(s.hit(10, 22), Some(Target::Approval));
        assert_eq!(s.hit(10, 23), Some(Target::Input));
        assert_eq!(s.hit(10, 24), Some(Target::Shortcuts));
        assert_eq!(s.hit(10, 25), None);
    }

    #[test]
    fn approval_wins_over_overlapping_main() {
        let mut s = shell();
        s.main = Area::new(0, 0, 80, 30);
        assert_eq!(s.hit(4, 21), Some(Target::Approval));
    }

    #[test]
    fn edges_are_half_open() {
        let a = Area::new(2, 3, 4, 2);
        assert!(a.contains(2, 3));
        assert!(a.contains(5, 4));
        assert!(!a.contains(6, 4));
        assert!(!a.contains(5, 5));
        assert!(!Area::default().contains(0, 0));
    }

    #[test]
    fn without_approval_banner_click_falls_to_main() {
        let mut s = shell();
        // 审批条离场后主区仍覆盖该行（真实布局里主区延伸到底部），
        // 此时同一点应落到主区，而不是变成死区。
        s.main = Area::new(0, 0, 80, 30);
        s.approval = None;
        assert_eq!(s.hit(10, 21), Some(Target::Main));
    }

    #[test]
    fn hit_map_prefers_last_registered_and_ignores_empty() {
        let mut m = HitMap::default();
        m.push(Zone::Tab { n: 1 }, Area::new(0, 0, 10, 1));
        m.push(Zone::Tab { n: 2 }, Area::new(5, 0, 10, 1));
        m.push(
            Zone::Scroll {
                total: 9,
                viewport: 3,
            },
            Area::new(0, 5, 0, 4),
        );
        assert!(m.scroll().is_none(), "零宽轨道不得登记");
        assert_eq!(m.hit(7, 0).map(|h| h.zone), Some(Zone::Tab { n: 2 }));
        assert_eq!(m.hit(2, 0).map(|h| h.zone), Some(Zone::Tab { n: 1 }));
        assert!(m.hit(40, 40).is_none());
        m.clear();
        assert!(m.hit(2, 0).is_none());
    }

    #[test]
    fn scroll_offset_maps_track_rows_to_top_distance() {
        let track = Area::new(40, 2, 1, 10);
        assert_eq!(offset_at(2, track, 100, 10), 0);
        assert_eq!(offset_at(6, track, 100, 10), 40);
        assert_eq!(offset_at(11, track, 100, 10), 90);
        assert_eq!(offset_at(1, track, 100, 10), 0, "轨道上方钳到顶部");
        assert_eq!(offset_at(30, track, 100, 10), 90, "轨道下方钳到最大");
        assert_eq!(
            offset_at(6, Area::new(40, 2, 1, 1), 100, 10),
            0,
            "单行无映射"
        );
        assert_eq!(offset_at(6, track, 8, 10), 0, "无溢出即顶部");
    }
}
