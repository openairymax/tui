// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

/// 定界符归一：`\(...\)` → `$...$`，`\[...\]` → `$$...$$`。
///
/// 代码区（围栏、行内代码、缩进代码块）内的反斜杠一律原样保留；未配对或
/// 反斜杠被转义（`\\(`）的场合不改写，避免把普通文本误判成公式。
pub(in crate::markdown) fn norm_src(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut fence: Option<(char, usize)> = None;
    let mut prev_blank = true;

    for line in src.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let had_nl = line.len() != body.len();
        let indent = body.len() - body.trim_start_matches(' ').len();
        let blank = body.trim().is_empty();

        let fenced = fence.is_some();
        let indented_code = !fenced && prev_blank && indent >= 4 && !blank;

        if let Some(mark) = fence_mark(body) {
            if fenced {
                if matches!(fence, Some((c, n)) if c == mark.0 && mark.1 >= n) {
                    fence = None;
                }
            } else if !indented_code {
                fence = Some(mark);
            }
        }

        if fenced || fence.is_some() || indented_code {
            out.push_str(body);
        } else {
            out.push_str(&norm_line(body));
        }
        if had_nl {
            out.push('\n');
        }
        prev_blank = blank;
    }
    out
}

/// 围栏判定：缩进 ≤3 空格后连续 ≥3 个 `` ` `` 或 `~`。
///
/// 反引号围栏的信息串不得再含反引号，否则不构成围栏（CommonMark 规定）。
fn fence_mark(line: &str) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let n = rest.chars().take_while(|c| *c == ch).count();
    if n < 3 {
        return None;
    }
    if ch == '`' && rest.chars().skip(n).any(|c| c == '`') {
        return None;
    }
    Some((ch, n))
}

/// 单行定界符改写。仅改写「同行存在配对闭合符」的场合。
fn norm_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mask = code_mask(&chars);
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    while i < chars.len() {
        // 转义反斜杠（`\\(`）整体跳过：它表示字面反斜杠，不是数学定界符
        if !mask[i] && chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == '\\' {
            out.push_str("\\\\");
            i += 2;
            continue;
        }
        let escaped = i + 1 < chars.len() && chars[i] == '\\' && !mask[i] && !mask[i + 1];
        if escaped {
            let pair = match chars[i + 1] {
                '(' => Some((')', "$")),
                '[' => Some((']', "$$")),
                _ => None,
            };
            if let Some((closer, mark)) = pair {
                if let Some(j) = close_at(&chars, &mask, i + 2, closer) {
                    out.push_str(mark);
                    out.extend(chars[i + 2..j].iter());
                    out.push_str(mark);
                    i = j + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 标记每个字符是否落在行内代码跨度内（含反引号定界符自身）。
fn code_mask(chars: &[char]) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    let mut open: Option<usize> = None;
    let mut i = 0;

    while i < chars.len() {
        if chars[i] != '`' {
            if open.is_some() {
                mask[i] = true;
            }
            i += 1;
            continue;
        }
        let n = chars.iter().skip(i).take_while(|c| **c == '`').count();
        match open {
            Some(t) if t == n => open = None,
            None => open = Some(n),
            _ => {}
        }
        for slot in mask.iter_mut().take((i + n).min(chars.len())).skip(i) {
            *slot = true;
        }
        i += n;
    }
    mask
}

/// 在 `from` 之后寻找未被代码跨度遮蔽的 `\` + `closer`。
fn close_at(chars: &[char], mask: &[bool], from: usize, closer: char) -> Option<usize> {
    let mut j = from;
    while j + 1 < chars.len() {
        if chars[j] == '\\' && !mask[j] && !mask[j + 1] && chars[j + 1] == closer {
            return Some(j);
        }
        j += 1;
    }
    None
}
