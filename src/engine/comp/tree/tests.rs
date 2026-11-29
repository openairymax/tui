// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 树组件用例（X3-13）：折叠展开、父级回溯、多选集合、全选、点击命中、
// 测量与渲染零溢出。单文件体积守则：实现与用例分文件。

use super::*;
use crate::engine::grid;
use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// root(1) → a(2) → a1(4)、b(3)。默认顶层折叠。
fn sample() -> Tree {
    let a = Node::new(2, "a").child(Node::new(4, "a1"));
    let b = Node::new(3, "b");
    Tree::new(vec![Node::new(1, "root").child(a).child(b)])
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::from(code)
}

/// 把 Buffer 逐行拍平成字符串，便于宽度与内容断言。
fn snapshot(tree: &mut Tree, w: u16, h: u16) -> Vec<String> {
    let area = Rect::new(0, 0, w, h);
    let mut buf = Buffer::empty(area);
    tree.layout(area);
    tree.render(&mut buf);
    (0..h)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0u16;
            while x < w {
                let sym = buf[(x, y)].symbol();
                line.push_str(sym);
                x += grid::width(sym).max(1) as u16;
            }
            line
        })
        .collect()
}

/// 折叠态只显示根；展开后子节点按序可见。
#[test]
fn collapse_and_expand_control_visible_rows() {
    let mut t = sample();
    assert_eq!(t.cursor_id(), Some(1));
    t.layout(Rect::new(0, 0, 20, 5));
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.cursor_id(), Some(1)); // 折叠时无下一行
    t.event(Input::Key(key(KeyCode::Right)));
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.cursor_id(), Some(2));
    t.event(Input::Key(key(KeyCode::Right)));
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.cursor_id(), Some(4));
}

/// 左键先折叠；已折叠时回到父级。
#[test]
fn left_collapses_then_walks_to_parent() {
    let mut t = sample();
    t.expand(1);
    t.expand(2);
    t.layout(Rect::new(0, 0, 20, 5));
    t.event(Input::Key(key(KeyCode::Home)));
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.cursor_id(), Some(2));
    // a 当前展开：左键折叠它，光标停在 a 本身。
    t.event(Input::Key(key(KeyCode::Left)));
    assert_eq!(t.cursor_id(), Some(2));
    // 再按左：a 已折叠，回到父节点 root。
    t.event(Input::Key(key(KeyCode::Left)));
    assert_eq!(t.cursor_id(), Some(1));
}

/// 多选模式下 Enter 切换选中，重复触发可取消。
#[test]
fn enter_toggles_in_multi_mode() {
    let mut t = sample();
    t.set_multi(true);
    t.expand(1);
    t.layout(Rect::new(0, 0, 20, 5));
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.event(Input::Key(key(KeyCode::Enter))), Act::Toggle(2));
    assert!(t.selected_ids().contains(&2));
    assert_eq!(t.event(Input::Key(key(KeyCode::Enter))), Act::Toggle(2));
    assert!(!t.selected_ids().contains(&2));
}

/// Ctrl+A 全选，再按一次清空。
#[test]
fn ctrl_a_toggles_all() {
    let mut t = sample();
    t.set_multi(true);
    t.layout(Rect::new(0, 0, 20, 5));
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(t.event(Input::Key(ctrl_a)), Act::ToggleAll(true));
    assert_eq!(t.selected_ids().len(), 4);
    assert_eq!(t.event(Input::Key(ctrl_a)), Act::ToggleAll(false));
    assert!(t.selected_ids().is_empty());
}

/// 单选模式：Space 只保留一个选中项。
#[test]
fn single_mode_keeps_one_selection() {
    let mut t = sample();
    t.expand(1);
    t.layout(Rect::new(0, 0, 20, 5));
    t.event(Input::Key(key(KeyCode::Down)));
    t.event(Input::Key(key(KeyCode::Char(' '))));
    t.event(Input::Key(key(KeyCode::Down)));
    t.event(Input::Key(key(KeyCode::Char(' '))));
    assert_eq!(t.selected_ids().len(), 1);
    assert!(t.selected_ids().contains(&3));
}

/// 点击按视口偏移换算行号，越界点击无动作。
#[test]
fn click_hits_visible_row_with_offset() {
    let mut t = sample();
    t.expand(1);
    t.expand(2);
    let area = Rect::new(2, 3, 20, 2);
    t.layout(area);
    // 光标移到末行，视口偏移 2（可见 [4,3]）。
    t.event(Input::Key(key(KeyCode::End)));
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 3,
        row: 3,
        modifiers: KeyModifiers::NONE,
    };
    assert_eq!(t.event(Input::Mouse { event: down, row: 3 }), Act::Toggle(4));
    assert_eq!(t.cursor_id(), Some(4));
    assert_eq!(t.event(Input::Mouse { event: down, row: 99 }), Act::None);
}

/// 测量不超可用空间；窄视口渲染逐行不越界。
#[test]
fn measure_and_render_stay_within_bounds() {
    let mut t = sample();
    t.set_multi(true);
    t.expand(1);
    t.expand(2);
    let s = t.measure(Size { w: 40, h: 10 });
    assert!(s.w <= 40 && s.h == 4, "{s:?}");
    let s = t.measure(Size { w: 3, h: 2 });
    assert!(s.w <= 3 && s.h <= 2, "{s:?}");
    for line in snapshot(&mut t, 10, 4) {
        assert!(grid::width(&line) <= 10, "{line:?}");
    }
}

/// 折叠后光标越界会被收敛，不会指向已不可见的兄弟节点。
#[test]
fn collapse_clamps_cursor() {
    let mut t = sample();
    t.expand(1);
    t.expand(2);
    t.layout(Rect::new(0, 0, 20, 5));
    t.event(Input::Key(key(KeyCode::End)));
    assert_eq!(t.cursor_id(), Some(3));
    t.expand(2);
    // 光标停在末行，折叠根后只剩根节点。
    t.event(Input::Key(key(KeyCode::Left))); // 3 无子节点，回到父级 1
    t.event(Input::Key(key(KeyCode::Left))); // 折叠根
    t.event(Input::Key(key(KeyCode::Down)));
    assert_eq!(t.cursor_id(), Some(1));
}

/// 选中行整行底色可被 Buffer 断言（与 table 同一注入点）。
#[test]
fn cursor_row_paints_background() {
    let mut t = sample();
    t.set_selected_style(Style::default().bg(ratatui::style::Color::Blue));
    let area = Rect::new(0, 0, 8, 2);
    let mut buf = Buffer::empty(area);
    t.layout(area);
    t.render(&mut buf);
    assert_eq!(buf[(0, 0)].bg, ratatui::style::Color::Blue);
    assert_eq!(buf[(0, 1)].bg, ratatui::style::Color::Reset);
}

/// 空树事件安全，度量为零。
#[test]
fn empty_tree_is_inert() {
    let mut t = Tree::new(Vec::new());
    assert_eq!(t.cursor_id(), None);
    assert_eq!(t.measure(Size { w: 10, h: 10 }), Size { w: 0, h: 0 });
    assert_eq!(t.event(Input::Key(key(KeyCode::Down))), Act::None);
    assert_eq!(t.event(Input::Key(key(KeyCode::Enter))), Act::None);
}

/// 深 10 层引导线对齐：非末子层画 `│`，末子层留白，本级取 `├─`/`└─`。
#[test]
fn deep_ten_level_guides_align() {
    // root → a（有兄弟 b，故 depth1 竖线延续）→ n2 → … → n9，共 10 层。
    let mut deep = Node::new(99, "n9");
    for i in (2..=8).rev() {
        deep = Node::new(90 + i, format!("n{i}")).child(deep);
    }
    let a = Node::new(2, "a").child(deep);
    let b = Node::new(3, "b");
    let mut t = Tree::new(vec![Node::new(1, "root").child(a).child(b)]);
    for id in [1usize, 2, 92, 93, 94, 95, 96, 97, 98] {
        t.expand(id);
    }
    let lines = snapshot(&mut t, 48, 11);
    // a 非末子 → `├─`；b 末子 → `└─`；根层无连接符。
    assert!(lines[1].starts_with("   ├─ ▾ a"), "line1={:?}", lines[1]);
    assert_eq!(t.cursor_id(), Some(1));
    // 第 10 层：depth0 留白、depth1 竖线延续、depth2~8 留白，末尾 `└─`。
    let want = format!("{}│  {}└─ · n9", "   ", "   ".repeat(7));
    assert!(
        lines[9].starts_with(&want),
        "line9={:?} want={:?}",
        lines[9],
        want
    );
    // 引导线不越界：每行显示宽度都不超过 48。
    for l in &lines {
        assert!(grid::width(l) <= 48, "overflow: {:?}", l);
    }
    assert_eq!(t.measure(Size { w: 48, h: 11 }).h, 11);
}
