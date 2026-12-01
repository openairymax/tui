// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 树组件（0.1.21 X3-13）：层级列表折叠展开 + 多选。
//
// 设计依据（§23.5.2 X3 复合层）：
//   - 与表格同守四段式契约：只写 `Buffer`、测量与布局分离、事件折成 `Act`。
//     tree 不引用 `App`，折叠状态与选中集合都由组件自持，上层只回写光标。
//   - 节点 id 由调用方分配并保证唯一：多选以 id 为键，折叠后子节点仍可处于
//     选中态（按路径存会把「折叠中选中」丢掉，展开后选择悄悄消失）。
//   - 可见行是派生量：每次导航/渲染都由 roots + 展开集合重算，不维护第二份
//     索引，避免折叠后行号与数据错位（table 的 sel 下标直接来自行集合）。
//   - 导航越界夹取不回绕；左键折叠、右键展开，折叠态按 id 记忆。
//   - 多选开关关闭时，Space/Enter 都走单选 `Select(id)`，上层无需分支。

// 组件先落地契约与回归，面板接线随后（X3-14）：未接线期间实例化点只在
// 测试内，按仓库既有口径对非测试构建豁免死代码，而非删除实现丢掉回归。
#![cfg_attr(not(test), allow(dead_code))]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Style,
};
use std::collections::HashSet;

use super::{Act, Component, Input, Size};
use crate::engine::grid;

/// 树节点：`id` 由调用方分配且全局唯一，`label` 为显示文本。
#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub id: usize,
    pub label: String,
    pub children: Vec<Node>,
}

impl Node {
    pub(crate) fn new(id: usize, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            children: Vec::new(),
        }
    }

    /// 追加一个子节点并返回自身，便于按层级书写构造链。
    pub(crate) fn child(mut self, node: Node) -> Self {
        self.children.push(node);
        self
    }
}

/// 可见行：对 roots 按展开集合展开后的一个节点，`depth` 用于缩进与父级回溯。
///
/// `guides` 记录祖先是「末子」的位图（第 d 位=深度 d 的祖先是否末子），
/// 渲染时据此决定该层画 `│` 还是留白；`last` 表示本节点在同级中是否末子，
/// 决定 `├─` / `└─`。位图随遍历下传，不为每行分配 Vec。
#[derive(Clone, Copy)]
struct Row<'a> {
    node: &'a Node,
    depth: u16,
    has_children: bool,
    last: bool,
    guides: u64,
}

/// 层级列表组件。数据由调用方以快照方式传入，折叠/选中状态自持。
pub(crate) struct Tree {
    roots: Vec<Node>,
    area: Rect,
    expanded: HashSet<usize>,
    selected: HashSet<usize>,
    cursor: usize,
    multi: bool,
    sel_style: Style,
}

impl Tree {
    pub(crate) fn new(roots: Vec<Node>) -> Self {
        Self {
            roots,
            area: Rect::default(),
            expanded: HashSet::new(),
            selected: HashSet::new(),
            cursor: 0,
            multi: false,
            sel_style: Style::default(),
        }
    }

    /// 开启多选。关闭时保留已有选中集合，但不影响单选语义。
    pub(crate) fn set_multi(&mut self, on: bool) {
        self.multi = on;
    }

    /// 选中行底色样式（由调用方注入，组件不依赖主题模块）。
    pub(crate) fn set_selected_style(&mut self, style: Style) {
        self.sel_style = style;
    }

    /// 预展开指定 id 的节点（顶层默认折叠）。
    pub(crate) fn expand(&mut self, id: usize) {
        self.expanded.insert(id);
    }

    /// 当前光标所在的可见行 id；空树返回 None。
    pub(crate) fn cursor_id(&self) -> Option<usize> {
        self.flatten().get(self.cursor).map(|r| r.node.id)
    }

    /// 当前光标所在的可见行下标（0 基）；空树恒为 0。
    pub(crate) fn cursor_index(&self) -> usize {
        self.cursor
    }

    /// 直接设置光标下标（越界夹取到末行）。供上层在每次事件前把业务光标
    /// 灌回组件——组件不持有跨帧会话，状态由调用方持久化（X3-14 面板接线）。
    pub(crate) fn set_cursor_index(&mut self, idx: usize) {
        let len = self.flatten().len();
        self.cursor = if len == 0 { 0 } else { idx.min(len - 1) };
    }

    /// 以给定 id 集合替换当前多选集合（用于跨事件恢复选中态）。
    pub(crate) fn replace_selected(&mut self, ids: impl IntoIterator<Item = usize>) {
        self.selected.clear();
        self.selected.extend(ids);
    }

    /// 当前选中集合的只读视图（多选）。
    pub(crate) fn selected_ids(&self) -> &HashSet<usize> {
        &self.selected
    }

    fn flatten(&self) -> Vec<Row<'_>> {
        fn walk<'a>(
            nodes: &'a [Node],
            depth: u16,
            exp: &HashSet<usize>,
            guides: u64,
            out: &mut Vec<Row<'a>>,
        ) {
            for (i, n) in nodes.iter().enumerate() {
                let last = i + 1 == nodes.len();
                out.push(Row {
                    node: n,
                    depth,
                    has_children: !n.children.is_empty(),
                    last,
                    guides,
                });
                if !n.children.is_empty() && exp.contains(&n.id) {
                    // 只把「父级是否末子」写进下传位图：渲染子行时，第 d 位
                    // 对应深度 d 的祖先，末子留白、非末子画竖线。
                    let mut next = guides;
                    if last {
                        next |= 1u64 << u32::from(depth.min(63));
                    }
                    walk(&n.children, depth + 1, exp, next, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, 0, &self.expanded, 0, &mut out);
        out
    }

    /// 把光标收敛到当前可见行范围内（折叠后光标可能越界）。
    fn clamp(&mut self, len: usize) {
        if len == 0 {
            self.cursor = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }

    /// 首个可见行的偏移量：保证光标在视口内（不回绕）。
    fn offset(&self, rows: usize) -> usize {
        let h = usize::from(self.area.height);
        if h == 0 || rows <= h {
            return 0;
        }
        if self.cursor < h {
            0
        } else {
            self.cursor + 1 - h
        }
    }

    /// 切换某个节点的选中态，返回登记后的动作。
    fn toggle(&mut self, id: usize) -> Act {
        if self.multi {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
        } else {
            self.selected.clear();
            self.selected.insert(id);
        }
        Act::Toggle(id)
    }

    fn all_ids(&self) -> Vec<usize> {
        fn walk(nodes: &[Node], out: &mut Vec<usize>) {
            for n in nodes {
                out.push(n.id);
                walk(&n.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.roots, &mut out);
        out
    }

    /// 可见行的元数据快照（id/深度/是否有子节点）。
    ///
    /// 事件处理先取快照再改自身状态：`flatten` 借出的是 `roots` 里的节点，
    /// 若在持有快照期间改 `expanded`/`cursor`，借用检查器会拒绝，且折叠后
    /// 行号会与旧视图错位。
    fn meta(&self) -> Vec<(usize, u16, bool)> {
        self.flatten()
            .iter()
            .map(|r| (r.node.id, r.depth, r.has_children))
            .collect()
    }

    fn key(&mut self, k: KeyEvent) -> Act {
        let rows = self.meta();
        let len = rows.len();
        if len == 0 {
            return Act::None;
        }
        self.clamp(len);
        match k.code {
            KeyCode::Up => {
                self.cursor = self.cursor.saturating_sub(1);
                Act::Up
            }
            KeyCode::Down => {
                self.cursor = (self.cursor + 1).min(len - 1);
                Act::Down
            }
            KeyCode::Home => {
                self.cursor = 0;
                Act::Top
            }
            KeyCode::End => {
                self.cursor = len - 1;
                Act::Bottom
            }
            KeyCode::Right => {
                let (id, _, has_children) = rows[self.cursor];
                if has_children {
                    self.expanded.insert(id);
                }
                Act::None
            }
            KeyCode::Left => {
                let (id, depth, _) = rows[self.cursor];
                if self.expanded.contains(&id) {
                    self.expanded.remove(&id);
                } else if depth > 0 {
                    // 回溯到最近一个 depth-1 的可见行（折叠态下父节点必然可见）。
                    if let Some(p) = (0..self.cursor).rev().find(|&i| rows[i].1 + 1 == depth) {
                        self.cursor = p;
                    }
                }
                Act::None
            }
            KeyCode::Enter => {
                let id = rows[self.cursor].0;
                self.toggle(id)
            }
            KeyCode::Char(' ') => {
                let id = rows[self.cursor].0;
                self.toggle(id)
            }
            KeyCode::Char('a') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let all = self.all_ids();
                let on = self.selected.len() < all.len();
                self.selected.clear();
                if on {
                    self.selected.extend(all);
                }
                Act::ToggleAll(on)
            }
            _ => Act::None,
        }
    }

    fn mouse(&mut self, kind: MouseEventKind, row: u16) -> Act {
        let rows = self.meta();
        let len = rows.len();
        if len == 0 {
            return Act::None;
        }
        let off = self.offset(len);
        let y = usize::from(row.saturating_sub(self.area.y));
        let idx = off + y;
        if y >= usize::from(self.area.height) || idx >= len {
            return Act::None;
        }
        match kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.cursor = idx;
                let id = rows[idx].0;
                self.toggle(id)
            }
            _ => Act::None,
        }
    }

    fn line(&self, r: Row<'_>) -> String {
        let mut s = String::new();
        // 祖先引导线：非末子画 `│`（延续竖线），末子留白对齐。
        for d in 0..usize::from(r.depth) {
            s.push_str(if (r.guides >> d) & 1 == 1 {
                "   "
            } else {
                "│  "
            });
        }
        // 本级入口：根节点不画连接符，其余按是否末子取 `└─` / `├─`。
        if r.depth > 0 {
            s.push_str(if r.last { "└─ " } else { "├─ " });
        }
        if r.has_children {
            s.push_str(if self.expanded.contains(&r.node.id) {
                "▾ "
            } else {
                "▸ "
            });
        } else {
            s.push_str("· ");
        }
        if self.multi {
            s.push_str(if self.selected.contains(&r.node.id) {
                "✓ "
            } else {
                "  "
            });
        }
        s.push_str(&r.node.label);
        s
    }
}

impl Component for Tree {
    fn measure(&self, avail: Size) -> Size {
        let rows = self.flatten();
        let extra = if self.multi { 2 } else { 0 };
        let mut w = 0usize;
        for r in &rows {
            // 每层引导 3 列；非根行再加 `├─`/`└─` 2 列；其后是展开符 2 列。
            let indent = 3 * usize::from(r.depth) + if r.depth > 0 { 2 } else { 0 };
            let want = indent + 2 + extra + grid::width(&r.node.label);
            w = w.max(want);
        }
        Size {
            w: (w.min(usize::from(avail.w))) as u16,
            h: (rows.len().min(usize::from(avail.h))) as u16,
        }
    }

    fn layout(&mut self, area: Rect) {
        self.area = area;
    }

    fn render(&self, buf: &mut Buffer) {
        let rows = self.flatten();
        if rows.is_empty() || self.area.width == 0 || self.area.height == 0 {
            return;
        }
        let off = self.offset(rows.len());
        let width = usize::from(self.area.width);
        let bottom = self.area.y.saturating_add(self.area.height);
        for (i, r) in rows.iter().enumerate().skip(off) {
            let y = self.area.y + (i - off) as u16;
            if y >= bottom {
                break;
            }
            let is_sel = i == self.cursor;
            if is_sel {
                for x in 0..self.area.width {
                    buf[(self.area.x + x, y)].set_style(self.sel_style);
                }
            }
            let text = grid::clip(&self.line(*r), width);
            let style = if is_sel {
                self.sel_style
            } else {
                Style::default()
            };
            buf.set_stringn(self.area.x, y, text, width, style);
        }
    }

    fn event(&mut self, input: Input) -> Act {
        match input {
            Input::Key(k) => self.key(k),
            Input::Mouse { event, row } => self.mouse(event.kind, row),
        }
    }
}

#[cfg(test)]
mod tests;
