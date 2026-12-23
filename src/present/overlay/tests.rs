// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::{compose_bottom_right, scrim};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Block, Paragraph, Widget},
};

fn dotted(w: u16, h: u16) -> Buffer {
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    for y in 0..h {
        for x in 0..w {
            buf[(x, y)].set_symbol("·");
        }
    }
    buf
}

/// X2-18b：一次合成内整块浮层落格，行行完整，不留半截。
#[test]
fn overlay_is_written_whole_in_one_pass() {
    let view = Rect::new(0, 0, 20, 5);
    let mut buf = dotted(20, 5);
    let drawn = compose_bottom_right(&mut buf, view, 6, 3, |b, r| {
        assert_eq!(r, Rect::new(14, 2, 6, 3), "贴右下角且尺寸不缩水");
        let text = Text::from(vec![
            Line::from("AAAAAA"),
            Line::from("BBBBBB"),
            Line::from("CCCCCC"),
        ]);
        Paragraph::new(text).render(r, b);
    });
    assert!(drawn);
    for y in 2..5 {
        for x in 14..20 {
            assert_ne!(buf[(x, y)].symbol(), "·", "浮层格 ({x},{y}) 未写入");
        }
    }
    assert_eq!(buf[(0, 0)].symbol(), "·", "浮层外不得被改写");
    assert_eq!(buf[(13, 4)].symbol(), "·", "浮层左邻格不得被改写");
}

/// X2-18b：请求大于视口时先裁到视口，写入不越界也不 panic。
#[test]
fn oversized_request_is_clipped_before_write() {
    let view = Rect::new(0, 0, 10, 4);
    let mut buf = dotted(10, 4);
    let drawn = compose_bottom_right(&mut buf, view, 40, 9, |b, r| {
        assert_eq!(r, view, "越界请求收敛为整视口");
        Block::default()
            .style(Style::default().bg(Color::Blue))
            .render(r, b);
    });
    assert!(drawn);
    for y in 0..4 {
        for x in 0..10 {
            assert_eq!(buf[(x, y)].bg, Color::Blue, "裁剪矩形应覆盖整视口");
        }
    }
}

/// X2-18b：空视口不成画，渲染器不被调用，缓冲不留残迹。
#[test]
fn empty_view_skips_draw() {
    let mut buf = dotted(4, 2);
    let mut called = false;
    let drawn = compose_bottom_right(&mut buf, Rect::new(0, 0, 0, 0), 3, 1, |_, _| {
        called = true;
    });
    assert!(!drawn);
    assert!(!called);
    assert_eq!(buf[(0, 0)].symbol(), "·");
}

/// X2-19a：遮罩只压暗区内单元格，区外一格不碰。
#[test]
fn scrim_dims_inside_only() {
    let mut buf = dotted(6, 3);
    scrim(&mut buf, Rect::new(1, 1, 3, 1));
    for x in 1..4 {
        assert!(
            buf[(x, 1)].modifier.contains(Modifier::DIM),
            "区内 ({x},1) 应被压暗"
        );
    }
    for (x, y) in [(0, 1), (4, 1), (1, 0), (1, 2)] {
        assert!(
            !buf[(x, y)].modifier.contains(Modifier::DIM),
            "区外 ({x},{y}) 不得被压暗"
        );
    }
}

/// X2-19a：遮罩区域先与缓冲区求交，越界部分不写、不 panic。
#[test]
fn scrim_clips_to_buffer() {
    let mut buf = dotted(4, 2);
    scrim(&mut buf, Rect::new(2, 1, 10, 10));
    assert!(buf[(3, 1)].modifier.contains(Modifier::DIM));
    assert!(!buf[(1, 1)].modifier.contains(Modifier::DIM));
}

/// X2-19b 视觉 golden：遮罩结果落在固定色阶表上，逐格可离线复算。
#[test]
fn scrim_shading_follows_fixed_tone_ladder() {
    let cases = [
        (Color::LightBlue, Color::White, Color::Blue, Color::Gray),
        (
            Color::Rgb(200, 100, 50),
            Color::Indexed(12),
            Color::Rgb(100, 50, 25),
            Color::Indexed(4),
        ),
        (Color::Reset, Color::Reset, Color::Reset, Color::Reset),
        (Color::Gray, Color::Black, Color::DarkGray, Color::Black),
    ];
    let mut buf = dotted(cases.len() as u16, 1);
    for (x, (fg, bg, _, _)) in cases.iter().enumerate() {
        buf[(x as u16, 0)].set_fg(*fg);
        buf[(x as u16, 0)].set_bg(*bg);
    }
    scrim(&mut buf, Rect::new(0, 0, cases.len() as u16, 1));
    for (x, (_, _, want_fg, want_bg)) in cases.iter().enumerate() {
        let cell = &buf[(x as u16, 0)];
        assert_eq!((cell.fg, cell.bg), (*want_fg, *want_bg), "第 {x} 档色阶");
        assert!(cell.modifier.contains(Modifier::DIM), "第 {x} 档须带 DIM");
    }
}
