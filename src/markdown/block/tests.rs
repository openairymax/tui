// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;
use pulldown_cmark::{Options, Parser};

fn render_md(md: &str, width: usize) -> Vec<Line<'static>> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_MATH);
    opts.insert(Options::ENABLE_FOOTNOTES);
    render(Parser::new_ext(md, opts), 0, width, Style::default())
}

fn joined(md: &str, width: usize) -> String {
    render_md(md, width)
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn paragraph_is_rendered() {
    let out = joined("你好世界", 40);
    assert!(out.contains("你好世界"));
}

#[test]
fn nested_quote_uses_two_bars() {
    let out = joined("> 一级\n>\n> > 二级", 60);
    assert!(out.contains("▏ 一级"));
    assert!(out.contains("▏ ▏ 二级"), "{out}");
}

#[test]
fn ordered_and_bullet_lists() {
    let out = joined("1. 第一\n2. 第二\n\n- 甲\n- 乙", 60);
    assert!(out.contains("1. 第一"));
    assert!(out.contains("2. 第二"));
    assert!(out.contains("• 甲"));
}

#[test]
fn nested_list_is_indented() {
    let out = joined("- 外层\n  - 内层", 60);
    assert!(out.contains("• 外层"));
    assert!(out.contains("  • 内层"), "{out}");
}

#[test]
fn task_list_uses_state_symbols() {
    let out = joined("- [ ] 待办\n- [x] 完成", 60);
    assert!(out.contains("○ 待办"));
    assert!(out.contains("● 完成"));
}

#[test]
fn heading_is_bold_and_colored() {
    let lines = render_md("# 大标题", 40);
    let span = lines[0].spans.iter().find(|s| s.content.contains("大标题"));
    assert!(span.is_some_and(|s| s.style.add_modifier.contains(Modifier::BOLD)));
    assert!(span.is_some_and(|s| s.style.fg == Some(style::primary())));
}

#[test]
fn rule_draws_separator() {
    let out = joined("前\n\n---\n\n后", 40);
    assert!(out.contains('─'));
}

#[test]
fn long_paragraph_wraps_within_width() {
    let md = "上下文窗口 hello 世界，全角标点：（测试）与组合字符 e\u{0301} 混排";
    for width in 12..=60usize {
        for line in render_md(md, width) {
            assert!(
                grid::line_w(&line.spans) <= width,
                "右溢: width={width} line={line:?}"
            );
        }
    }
}

#[test]
fn hanging_indent_aligns_continuation() {
    let md = "- 一个足够长的列表项内容，需要在多个物理行上折行显示";
    let lines = render_md(md, 24);
    let lead = grid::line_w(&lines[0].spans);
    assert!(lines.len() > 1, "应折行: {lines:?}");
    for line in &lines[1..] {
        let w = grid::line_w(&line.spans);
        assert!(w <= 24, "续行右溢: {line:?}");
    }
    assert!(lead > 0);
}

#[test]
fn table_is_laid_out() {
    let md = "| 名称 | 数值 |\n|:---|---:|\n| 苹果 | 12 |";
    let out = joined(md, 60);
    assert!(out.contains("名称"), "OUT=[{out}]");
    assert!(out.contains("苹果"), "OUT=[{out}]");
    assert!(out.contains('│'), "OUT=[{out}]");
}

#[test]
fn code_fence_renders_body() {
    let out = joined("```rust\nfn main() {}\n```", 60);
    assert!(out.contains("fn main() {}"));
}

#[test]
fn footnote_reference_and_definition() {
    let out = joined("正文[^1]\n\n[^1]: 脚注内容", 60);
    assert!(out.contains("[1]"));
    assert!(out.contains("脚注内容"));
}

#[test]
fn unclosed_fence_keeps_content() {
    let out = joined("```\n未闭合代码", 60);
    assert!(out.contains("未闭合代码"));
}

#[test]
fn indent_is_applied_to_every_line() {
    let lines = render(Parser::new("你好"), 4, 40, Style::default());
    assert!(lines[0].to_string().starts_with("    你好"));
}
