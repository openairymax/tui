// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


pub(super) fn split_kv(trimmed: &str) -> Option<(&str, &str)> {
    let idx = trimmed.find(':')?;
    let k = trimmed[..idx].trim();
    if k.is_empty() || k.contains(' ') {
        return None;
    }
    let mut v = trimmed[idx + 1..].trim();
    // YAML 行内注释：空白后的 # 起为注释（值含 # 且前有空白时截断）
    if let Some(c) = v.find(" #") {
        v = v[..c].trim();
    }
    Some((k, v))
}

/// YAML 标量转义：含 `: `、` #`、引号、换行或首尾空格时加双引号。
///
/// 之前所有值都裸写，extra_headers（如 `anthropic-version: 2023-06-01`）
/// 与含冒号的模型名会把一行拆成非法结构，daemon 解析失败。
pub(super) fn yaml_scalar(v: &str) -> String {
    let risky = v.is_empty()
        || v.contains(": ")
        || v.contains(" #")
        || v.starts_with('#')
        || v.starts_with('-')
        || v.starts_with(' ')
        || v.ends_with(' ')
        || v.chars()
            .any(|c| matches!(c, '"' | '\'' | '\n' | '\r' | '\t' | '{' | '}' | '[' | ']'));
    if !risky {
        return v.to_string();
    }
    let mut s = String::with_capacity(v.len() + 2);
    s.push('"');
    for c in v.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            _ => s.push(c),
        }
    }
    s.push('"');
    s
}

/// 去引号（YAML 字符串值可能带引号）。
pub(super) fn unquote(v: &str) -> &str {
    let v = v.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        &v[1..v.len() - 1]
    } else {
        v
    }
}
