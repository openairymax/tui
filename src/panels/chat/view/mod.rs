// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 对话虚拟视图（0.1.9 W8）：行高缓存 + 视口切片。
//
// 每帧流程：头部全物化（恒小）→ 线性扫全部消息仅做 HashMap 查找与
// 前缀和 → 只物化与窗口相交的消息块 → 流式尾段全物化（本身 O(1)）。
// 行高依赖宽度与折叠态，任一变化全量失效。
//
// 0.1.19 U9（TUI 方案 §6.10 #2）：投影再收两道界——单轮块行数钳到
// MAX_CELLS_PER_TURN（超出以裁剪标记收尾，Alt+O 展开取全量）；单帧物化
// 区间由 engine::window 按可视区间裁定，超出 60 条 / 1,000 行预算时裁剪。
// 行高记账仍按全量精确进行，总行数与滚动语义不随窗口变化。
//
// 0.1.19 U10（§6.10 #3）：视口外旧回合只保留行高摘要，已物化的完整块
// 最多保留 RETAINED_TURNS_LIMIT 条；上滚重新进入视口时按需重新投影。
//
// X2-17a：复用判定同时看稳定 id 与内容签名——同 id 内容变化（会话恢复的
// upsert、就地补写）不得命中旧行。

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};

use ratatui::{
    style::Style,
    text::{Line, Span},
};

use crate::app::{App, ChatMessage, MessageRole};
use crate::budget::{MAX_CELLS_PER_TURN, RETAINED_TURNS_LIMIT};
use crate::engine::block::{slice_out, Index};
use crate::engine::window::{self, Span as Win};
use crate::gccp::FlowPhase;
use crate::style;

use super::{block, flow, welcome};

/// 回合分隔线固定行数（分隔线 + 空行）。内容与回合耗时相关不可缓存，
/// 但行数恒定，虚拟化按固定行数计入块高。
const SEP_LINES: u32 = 2;

/// 缓存保留余量：消息队列挤位（pop_front）后行高缓存可能残留被挤掉的
/// 条目，超过 MAX_CHAT_MESSAGES + 余量时按现存最老 id 修剪。
const CACHE_SLACK: usize = 512;

/// 一帧布局结果：视口内行 + 内容总行数 + 顶部行偏移。
pub(crate) struct ChatFrame {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) total: usize,
    pub(crate) from_top: usize,
    /// 视口内工具卡的行区间（相对视口首行，右开）与消息 id（X5-11a）。
    pub(crate) cards: Vec<(u16, u16, u64)>,
}

/// 已物化回合块：`compact`、逐条展开态与内容签名共同参与复用判定，
/// 任一不符即重投影。
struct Cell {
    id: u64,
    compact: bool,
    expanded: bool,
    sig: u64,
    lines: Vec<Line<'static>>,
}

/// 块内容签名（X2-17a）：身份只能证明「是同一条消息」，不能证明「内容没变」。
/// 渲染相关字段（角色/时间戳/原始字节数/长度）加内容首尾各 32 字节采样，
/// 保持每帧 O(1)——对整段内容做全量哈希会把逐帧成本拉回与历史字节数成正比，
/// 反而抵消虚拟化收益。
fn sig(msg: &ChatMessage) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(&msg.role).hash(&mut h);
    msg.timestamp.hash(&mut h);
    msg.original_bytes.hash(&mut h);
    msg.content.len().hash(&mut h);
    let bytes = msg.content.as_bytes();
    bytes[..bytes.len().min(32)].hash(&mut h);
    bytes[bytes.len().saturating_sub(32)..].hash(&mut h);
    h.finish()
}

/// 对话虚拟视图：按消息稳定 id 缓存（compact, 折叠后行数）。
///
/// 缓存随 App 生命周期跨帧、跨 tab 复用；消息 id 单调分配且从不复用，
/// 任何历史变化（/clear、挤位、新增）都不会产生假命中。
#[derive(Default)]
pub struct ChatView {
    width: usize,
    expanded: bool,
    heights: HashMap<u64, (bool, bool, u64, u32)>,
    /// 已物化旧回合（LRU 序）：视口外最多保留 RETAINED_TURNS_LIMIT 条。
    cells: VecDeque<Cell>,
    /// 行高缓存是否已完整走完一帧；冷启动首帧据此启用 30 条初帧预算。
    primed: bool,
    #[cfg(test)]
    measured: u64,
    #[cfg(test)]
    rendered: u64,
    /// 本帧复用的已物化行数（X2-17b）。
    #[cfg(test)]
    reused: u64,
    /// 本帧重新投影的行数（X2-17b）。
    #[cfg(test)]
    fresh: u64,
}

impl ChatView {
    pub fn new() -> Self {
        Self::default()
    }

    /// 计算一帧可见行。`all = true` 供测试：全量物化，用于等价性比对。
    pub(crate) fn layout(
        &mut self,
        app: &App,
        width: usize,
        viewport: usize,
        all: bool,
    ) -> ChatFrame {
        self.layout_from(
            app,
            width,
            viewport,
            all,
            app.scroll_offset,
            app.browse_expanded,
        )
    }

    /// 指定滚动偏移与展开态的布局（X8-04a）：全量会话视图与对话区共用
    /// 同一虚拟视图和行高缓存，仅「距底偏移 / 是否展开折叠」由调用方给出。
    /// 这样 Ctrl+O 回看长会话不会另起一套测量，切换视图也只多一次缓存失效。
    pub(crate) fn layout_from(
        &mut self,
        app: &App,
        width: usize,
        viewport: usize,
        all: bool,
        scroll: u16,
        expanded: bool,
    ) -> ChatFrame {
        self.sync(width, expanded);
        #[cfg(test)]
        {
            self.reused = 0;
            self.fresh = 0;
        }

        let mut head: Vec<Line<'static>> = Vec::new();
        flow::render_header(&mut head, app, width);

        // 空态欢迎页（无消息且处于对话阶段时占据正文）
        let mut welcome_seg: Vec<Line<'static>> = Vec::new();
        if app.messages.is_empty() && app.flow_phase == FlowPhase::Chat {
            welcome::append(&mut welcome_seg, width, viewport, app);
        }

        // 块索引：命中缓存即零内容渲染，未命中才物化测量
        let idx = Index::build(
            (0..app.messages.len()).map(|i| self.block_height(app, i, width)),
            head.len() + welcome_seg.len(),
        );

        let mut tail: Vec<Line<'static>> = Vec::new();
        flow::render_tail(&mut tail, app, width);

        let total = idx.end() + tail.len();
        // 行级滚动语义：scroll_offset 为「距底部向上滚的行数」，反转为距顶偏移
        let max_offset = total.saturating_sub(viewport);
        let from_top = max_offset.saturating_sub((scroll as usize).min(max_offset));
        let (w0, w1) = if all {
            (0, total)
        } else {
            (from_top, from_top + viewport)
        };

        // 只物化与窗口 [w0, w1) 相交的行块；窗口再经投影预算裁定
        let (m0, m1) = idx.visible(w0, w1);
        let win = if all {
            Win {
                start: 0,
                end: idx.len(),
            }
        } else if m0 >= m1 {
            Win { start: 0, end: 0 }
        } else {
            // 冷启动且视口贴底：首帧只投影最近 30 条，第二帧补满
            let initial = !self.primed && from_top + viewport >= total;
            window::project(idx.len(), m0, m1 - 1, idx.spans(), initial)
        };
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(w1.saturating_sub(w0));
        slice_out(&mut lines, &head, 0, w0, w1);
        if !welcome_seg.is_empty() {
            slice_out(&mut lines, &welcome_seg, head.len(), w0, w1);
        }
        let mut seg: Vec<Line<'static>> = Vec::new();
        let mut cards: Vec<(u16, u16, u64)> = Vec::new();
        for at in win.start..win.end {
            seg.clear();
            self.push_block(app, at, width, &mut seg, !all);
            let b0 = idx.start(at);
            slice_out(&mut lines, &seg, b0, w0, w1);
            // 卡片落格：只记与视口相交的工具卡（X5-11a 点击反查）。
            if !all && block::is_tool(app.messages[at].role) {
                let lo = b0.max(w0);
                let hi = (b0 + seg.len()).min(w1);
                if lo < hi {
                    cards.push(((lo - w0) as u16, (hi - w0) as u16, app.messages[at].id));
                }
            }
        }
        slice_out(&mut lines, &tail, idx.end(), w0, w1);

        self.trim(app, m0, m1);
        self.primed = true;
        self.prune(app);
        ChatFrame {
            lines,
            total,
            from_top,
            cards,
        }
    }

    /// 第 idx 条消息块行数：回合分隔线恒定 + 消息块（缓存或测量）。
    fn block_height(&mut self, app: &App, idx: usize, width: usize) -> u32 {
        let msg = &app.messages[idx];
        let sep = if msg.role == MessageRole::User && idx > 0 {
            SEP_LINES
        } else {
            0
        };
        let compact =
            idx > 0 && block::is_tool(app.messages[idx - 1].role) && block::is_tool(msg.role);
        let sig = sig(msg);
        let expanded = self.expanded || app.expanded_cards.contains(&msg.id);
        let body = match self.heights.get(&msg.id) {
            Some((c, e, s, h)) if *c == compact && *e == expanded && *s == sig => *h,
            _ => self.measure(app, idx, width, compact, expanded, sig),
        };
        sep + body
    }

    /// 物化一次测量块高并写入缓存（与窗口物化走同一渲染路径，保证一致）。
    fn measure(
        &mut self,
        app: &App,
        idx: usize,
        width: usize,
        compact: bool,
        expanded: bool,
        sig: u64,
    ) -> u32 {
        let mut seg: Vec<Line<'static>> = Vec::new();
        self.body(app, idx, width, compact, expanded, &mut seg);
        let h = seg.len() as u32;
        self.heights
            .insert(app.messages[idx].id, (compact, expanded, sig, h));
        #[cfg(test)]
        {
            self.measured += 1;
        }
        h
    }

    /// 物化窗口相交块的行（含前置回合分隔线）。`cache = false` 时
    /// 全量测试路径直接投影，不写物化缓存。
    fn push_block(
        &mut self,
        app: &App,
        idx: usize,
        width: usize,
        out: &mut Vec<Line<'static>>,
        cache: bool,
    ) {
        let msg = &app.messages[idx];
        if msg.role == MessageRole::User && idx > 0 {
            block::push_turn_separator(out, app);
        }
        let compact =
            idx > 0 && block::is_tool(app.messages[idx - 1].role) && block::is_tool(msg.role);
        let expanded = self.expanded || app.expanded_cards.contains(&msg.id);
        if cache {
            self.cell(app, idx, width, compact, out);
        } else {
            self.body(app, idx, width, compact, expanded, out);
        }
    }

    /// 取一条已物化回合块：命中即复用（LRU 移到队尾），未命中才重新投影。
    fn cell(
        &mut self,
        app: &App,
        idx: usize,
        width: usize,
        compact: bool,
        out: &mut Vec<Line<'static>>,
    ) {
        let id = app.messages[idx].id;
        let sig = sig(&app.messages[idx]);
        let expanded = self.expanded || app.expanded_cards.contains(&id);
        let hit = self
            .cells
            .iter()
            .position(|c| c.id == id && c.compact == compact && c.expanded == expanded && c.sig == sig);
        if let Some(pos) = hit {
            if let Some(cell) = self.cells.remove(pos) {
                out.extend(cell.lines.iter().cloned());
                #[cfg(test)]
                {
                    self.reused += cell.lines.len() as u64;
                }
                self.cells.push_back(cell);
            }
            return;
        }
        let mut seg: Vec<Line<'static>> = Vec::new();
        self.body(app, idx, width, compact, expanded, &mut seg);
        out.extend(seg.iter().cloned());
        #[cfg(test)]
        {
            self.fresh += seg.len() as u64;
        }
        self.cells.push_back(Cell {
            id,
            compact,
            expanded,
            sig,
            lines: seg,
        });
        #[cfg(test)]
        {
            self.rendered += 1;
        }
    }

    /// 视口外旧回合降为行高摘要：完整块只保留最近 RETAINED_TURNS_LIMIT 条。
    fn trim(&mut self, app: &App, lo: usize, hi: usize) {
        let bounds = if lo < hi {
            match (app.messages.get(lo), app.messages.get(hi - 1)) {
                (Some(first), Some(last)) => (first.id, last.id),
                _ => return,
            }
        } else {
            (u64::MAX, 0)
        };
        let mut outside = self
            .cells
            .iter()
            .filter(|c| c.id < bounds.0 || c.id > bounds.1)
            .count();
        while outside > RETAINED_TURNS_LIMIT {
            let evictable = self
                .cells
                .front()
                .is_some_and(|c| c.id < bounds.0 || c.id > bounds.1);
            if !evictable {
                break;
            }
            self.cells.pop_front();
            outside -= 1;
        }
    }

    /// 渲染单条消息块并按单轮 cell 上限钳位（展开态取全量）。
    fn body(
        &self,
        app: &App,
        idx: usize,
        width: usize,
        compact: bool,
        expanded: bool,
        out: &mut Vec<Line<'static>>,
    ) {
        let base = out.len();
        block::render(out, &app.messages[idx], width, compact, expanded);
        if expanded {
            return;
        }
        let len = out.len() - base;
        if len <= MAX_CELLS_PER_TURN {
            return;
        }
        let clipped = len - (MAX_CELLS_PER_TURN - 1);
        out.truncate(base + MAX_CELLS_PER_TURN - 1);
        out.push(Line::from(Span::styled(
            window::clip_marker(clipped),
            Style::default().fg(style::faint()),
        )));
    }

    /// 行数依赖宽度与折叠态：任一变化全量失效。
    fn sync(&mut self, width: usize, expanded: bool) {
        if self.width != width || self.expanded != expanded {
            self.heights.clear();
            self.cells.clear();
            self.width = width;
            self.expanded = expanded;
            self.primed = false;
        }
    }

    /// 修剪被消息队列挤掉的缓存残留（id 单调不复用，按下界 retain）。
    fn prune(&mut self, app: &App) {
        if self.heights.len() <= crate::app::MAX_CHAT_MESSAGES + CACHE_SLACK {
            return;
        }
        match app.messages.front() {
            Some(front) => {
                let min_id = front.id;
                self.heights.retain(|id, _| *id >= min_id);
            }
            None => self.heights.clear(),
        }
    }

    /// 本帧行复用率（X2-17b）：复用行 ÷ 投影行总数；无投影行时视为全复用。
    /// 只读本帧计数，供用例量化「未变行跳过」的实效。
    #[cfg(test)]
    fn reuse_rate(&self) -> f64 {
        let total = self.reused + self.fresh;
        if total == 0 {
            return 1.0;
        }
        self.reused as f64 / total as f64
    }
}


#[cfg(test)]
mod tests;
