// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 对话区链接命中（0.1.21 IS-16 / X5-11b）：把已排版行里的裸地址登记成可点
// 区域。
//
// 作用对象是**最终呈现文本**（已完成 markdown 解析、换行与净化），因此与
// 上游解析细节解耦：无论地址来自 `[说明](url)` 的附注、自动链接还是正文里
// 的裸地址，只要落在屏幕上就可点。跨行折断的地址不登记——它仍作为文本
// 可见，但切片后已不是完整地址，点开一个截断的 URL 只会得到错误页面。

use ratatui::layout::Rect;
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use crate::engine::hit::{HitMap, Zone};

/// 行尾标点：句末符号与闭合括号常紧贴地址，属排版而非地址本体。
const TRAILING: &[char] = &[
    '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'',
];

/// 扫描一行文本，返回 `(起始列, 显示宽度, 地址)`。列按显示宽度计，
/// 全角字符不会让命中区错位。
///
/// 地址按 ASCII 收尾：正文里「链接后直接跟中文」极常见，而 IRI 与非 ASCII
/// 边界无法从字形上区分（`https://a.io/x，然后` 的后半段不是地址）。宁可
/// 不识别国际化域名，也不把中文句子吞进地址——点开一个被污染的 URL 比
/// 不可点更糟。
pub(crate) fn scan(text: &str) -> Vec<(u16, u16, String)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(rel) = find_scheme(&text[at..]) {
        let start = at + rel;
        let rest = &text[start..];
        let end = url_end(rest);
        let cand = trim_tail(&rest[..end]);
        if crate::engine::openurl::openable(cand) {
            let col = UnicodeWidthStr::width(&text[..start]) as u16;
            let w = UnicodeWidthStr::width(cand) as u16;
            out.push((col, w, cand.to_string()));
        }
        // 跳过候选（含被裁掉的尾部标点），避免在同一地址上原地打转。
        at = start + end.max(1);
    }
    out
}

/// 把可见行的地址登记进命中表。第 `i` 行落在 `area.y + i`，与
/// `Paragraph` 自上而下的排布一致。
pub(crate) fn register(hits: &mut HitMap, lines: &[Line<'_>], area: Rect) {
    for (i, line) in lines.iter().enumerate() {
        let row = area.y.saturating_add(i as u16);
        if row >= area.bottom() {
            break;
        }
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        for (col, w, url) in scan(&text) {
            let x = area.x.saturating_add(col);
            let width = w.min(area.right().saturating_sub(x));
            hits.push(
                Zone::Link { url },
                Rect {
                    x,
                    y: row,
                    width,
                    height: 1,
                },
            );
        }
    }
}

/// 定位最早出现的 web 协议头。
fn find_scheme(s: &str) -> Option<usize> {
    let a = s.find("http://");
    let b = s.find("https://");
    match (a, b) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (Some(x), Some(y)) => Some(x.min(y)),
    }
}

/// 地址在行内的字节终界：空白、非 ASCII、控制字符与排版包裹符都终止地址。
fn url_end(s: &str) -> usize {
    s.find(|c: char| {
        !c.is_ascii() || c.is_ascii_whitespace() || c.is_ascii_control() || matches!(c, '<' | '>' | '"' | '`' | '\\')
    })
    .unwrap_or(s.len())
}

fn trim_tail(s: &str) -> &str {
    s.trim_end_matches(TRAILING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Span;

    fn line(parts: &[&str]) -> Line<'static> {
        Line::from(
            parts
                .iter()
                .map(|p| Span::raw(p.to_string()))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn finds_a_bare_address_with_its_column() {
        let got = scan("详见 https://example.com/doc 末尾");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 5, "起始列为显示宽度");
        assert_eq!(got[0].2, "https://example.com/doc");
    }

    #[test]
    fn trims_sentence_punctuation() {
        let got = scan("见 https://a.io/x，然后");
        assert_eq!(got[0].2, "https://a.io/x", "中文紧随其后不得并入地址");
        let got = scan("见 https://a.io/x。");
        assert_eq!(got[0].2, "https://a.io/x", "全角句号不算地址");
        let got = scan("(https://a.io/x)");
        assert_eq!(got[0].0, 1, "左括号占一列");
        assert_eq!(got[0].2, "https://a.io/x", "闭合括号属于排版");
    }

    #[test]
    fn counts_full_width_prefix_correctly() {
        let got = scan("链接：https://a.io");
        assert_eq!(got[0].0, 6, "三个全角字符占 6 列");
    }

    #[test]
    fn finds_every_address_in_one_line() {
        let got = scan("https://a.io 与 https://b.io");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].2, "https://a.io");
        assert_eq!(got[1].2, "https://b.io");
    }

    #[test]
    fn ignores_lines_without_addresses() {
        assert!(scan("普通正文，没有链接").is_empty());
        assert!(scan("http://").is_empty(), "缺主机不算地址");
        assert!(scan("ftp://a.io").is_empty(), "非 web 协议不登记");
    }

    #[test]
    fn registers_rows_relative_to_the_area() {
        let mut hits = HitMap::new();
        let area = Rect {
            x: 2,
            y: 5,
            width: 40,
            height: 3,
        };
        let lines = vec![
            line(&["无链接"]),
            line(&["打开 ", "https://a.io/x"]),
            line(&["https://b.io"]),
        ];
        register(&mut hits, &lines, area);
        let first = hits.hit(2 + 5, 6).expect("第二行首列之后应命中");
        assert!(matches!(&first.zone, Zone::Link { url } if url.as_str() == "https://a.io/x"));
        let second = hits.hit(2, 7).expect("第三行行首应命中");
        assert!(matches!(&second.zone, Zone::Link { url } if url.as_str() == "https://b.io"));
        assert!(hits.hit(2 + 20, 5).is_none(), "无链接行不登记");
    }

    #[test]
    fn rows_outside_the_area_are_skipped() {
        let mut hits = HitMap::new();
        let area = Rect {
            x: 0,
            y: 0,
            width: 20,
            height: 1,
        };
        let lines = vec![line(&["https://a.io"]), line(&["https://b.io"])];
        register(&mut hits, &lines, area);
        assert!(hits.hit(0, 0).is_some());
        assert!(hits.hit(0, 1).is_none(), "越出视口的行不登记");
    }
}
