// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::sym::{silent, sym};

/// 数学片段降级：LaTeX → 终端可读线性表达式（产物无反斜杠）。
pub(in crate::markdown) fn degrade(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut buf = String::with_capacity(tex.len());
    let mut i = 0;
    emit(&chars, &mut i, &mut buf);
    unicodeit::replace(buf.trim())
}

/// 顺序消费字符序列，把命令换成受限符号表内的终端字形。
fn emit(chars: &[char], i: &mut usize, out: &mut String) {
    while *i < chars.len() {
        let c = chars[*i];

        if c == '&' {
            out.push(' ');
            *i += 1;
            continue;
        }
        if c == '{' {
            if matches!(out.chars().last(), Some('^') | Some('_')) {
                out.push('{');
                *i += 1;
            } else {
                out.push_str(&group(chars, i));
            }
            continue;
        }
        if c != '\\' {
            out.push(c);
            *i += 1;
            continue;
        }

        *i += 1;
        if *i >= chars.len() {
            return;
        }
        let n = chars[*i];
        if n == '\\' {
            out.push_str(" ; ");
            *i += 1;
            continue;
        }
        if !n.is_ascii_alphabetic() {
            match n {
                ',' | ';' | ':' | '!' | ' ' | '/' => out.push(' '),
                _ => out.push(n),
            }
            *i += 1;
            continue;
        }

        let start = *i;
        while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
            *i += 1;
        }
        let name: String = chars[start..*i].iter().collect();
        cmd(&name, chars, i, out);
    }
}

/// 单条命令的降级规则。
fn cmd(name: &str, chars: &[char], i: &mut usize, out: &mut String) {
    match name {
        "frac" | "dfrac" | "tfrac" | "cfrac" => {
            let a = group(chars, i);
            let b = group(chars, i);
            out.push_str(&paren(&a));
            out.push('/');
            out.push_str(&paren(&b));
        }
        "sqrt" => {
            let idx = bracket(chars, i);
            let x = group(chars, i);
            if let Some(k) = idx {
                out.push_str(&sup_of(&k));
            }
            out.push('√');
            out.push_str(&paren(&x));
        }
        "binom" | "dbinom" | "tbinom" => {
            let a = group(chars, i);
            let b = group(chars, i);
            out.push_str("C(");
            out.push_str(&a);
            out.push(',');
            out.push_str(&b);
            out.push(')');
        }
        "pmod" => {
            let a = group(chars, i);
            out.push_str("(mod ");
            out.push_str(&a);
            out.push(')');
        }
        "overset" | "stackrel" | "underset" => {
            let a = group(chars, i);
            let b = group(chars, i);
            out.push_str(&b);
            out.push(' ');
            out.push_str(&a);
        }
        "operatorname" | "text" | "textrm" | "textnormal" | "textup" | "mbox" | "mathrm"
        | "mathbf" | "mathit" | "mathsf" | "mathtt" | "mathcal" | "mathfrak" | "mathbb"
        | "boldsymbol" => {
            let a = group(chars, i);
            out.push_str(&a);
        }
        "begin" | "end" | "color" | "textcolor" | "class" | "style" | "label" | "tag"
        | "hspace" | "vspace" | "mspace" | "phantom" | "hphantom" | "vphantom" | "rule" => {
            let _ = group(chars, i);
        }
        "hat" | "widehat" => accent(chars, i, out, '\u{302}'),
        "bar" | "overline" => accent(chars, i, out, '\u{305}'),
        "tilde" | "widetilde" => accent(chars, i, out, '\u{303}'),
        "vec" => accent(chars, i, out, '\u{20d7}'),
        "dot" => accent(chars, i, out, '\u{307}'),
        "ddot" => accent(chars, i, out, '\u{308}'),
        "acute" => accent(chars, i, out, '\u{301}'),
        "grave" => accent(chars, i, out, '\u{300}'),
        "breve" => accent(chars, i, out, '\u{306}'),
        "check" => accent(chars, i, out, '\u{30c}'),
        "underline" => accent(chars, i, out, '\u{332}'),
        "quad" | "qquad" | "enspace" | "enskip" | "space" => out.push(' '),
        _ => {
            if let Some(s) = sym(name) {
                out.push_str(s);
            } else if !silent(name) {
                out.push_str(name);
            }
        }
    }
}

/// 取一个参数：`{...}` 分组、单条命令或单个字符。产物已降级。
fn group(chars: &[char], i: &mut usize) -> String {
    skip_ws(chars, i);
    if *i < chars.len() && chars[*i] == '{' {
        if let Some(end) = match_brace(chars, *i) {
            let inner: Vec<char> = chars[*i + 1..end].to_vec();
            let mut buf = String::new();
            let mut j = 0;
            emit(&inner, &mut j, &mut buf);
            *i = end + 1;
            return buf;
        }
        *i += 1;
        return String::new();
    }
    atom(chars, i)
}

/// 取一个原子：`{...}` 分组、单条命令或单个字符。
fn atom(chars: &[char], i: &mut usize) -> String {
    if *i >= chars.len() {
        return String::new();
    }
    if chars[*i] == '{' {
        return group(chars, i);
    }
    if chars[*i] != '\\' {
        let c = chars[*i];
        *i += 1;
        return c.to_string();
    }

    let mut buf = String::new();
    *i += 1;
    if *i >= chars.len() {
        return buf;
    }
    if chars[*i].is_ascii_alphabetic() {
        let start = *i;
        while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
            *i += 1;
        }
        let name: String = chars[start..*i].iter().collect();
        cmd(&name, chars, i, &mut buf);
        return buf;
    }
    let c = chars[*i];
    *i += 1;
    if c != '\\' {
        buf.push(c);
    }
    buf
}

/// 可选方括号参数（如 `\sqrt[3]{x}` 的 `3`）。
fn bracket(chars: &[char], i: &mut usize) -> Option<String> {
    let save = *i;
    skip_ws(chars, i);
    if *i >= chars.len() || chars[*i] != '[' {
        *i = save;
        return None;
    }
    let mut j = *i + 1;
    while j < chars.len() && chars[j] != ']' {
        j += 1;
    }
    if j >= chars.len() {
        *i = save;
        return None;
    }
    let inner: Vec<char> = chars[*i + 1..j].to_vec();
    let mut buf = String::new();
    let mut k = 0;
    emit(&inner, &mut k, &mut buf);
    *i = j + 1;
    Some(buf)
}

/// 组合附加符：基字后追加 Unicode 组合标记。
fn accent(chars: &[char], i: &mut usize, out: &mut String, mark: char) {
    let base = group(chars, i);
    out.push_str(&base);
    out.push(mark);
}

fn skip_ws(chars: &[char], i: &mut usize) {
    while *i < chars.len() && chars[*i] == ' ' {
        *i += 1;
    }
}

/// 花括号配对（跳过 `\{` / `\}` 转义）。`open` 必须指向 `{`。
fn match_brace(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 2;
                continue;
            }
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 分子/分母/根号内容按需加括号：单原子裸出，含运算符才包裹。
fn paren(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if s.chars().any(needs_paren) {
        format!("({s})")
    } else {
        s.to_string()
    }
}

fn needs_paren(c: char) -> bool {
    matches!(
        c,
        ' ' | '+'
            | '-'
            | '×'
            | '÷'
            | '·'
            | '*'
            | '/'
            | '='
            | '<'
            | '>'
            | '≤'
            | '≥'
            | '≠'
            | '≈'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | ','
            | ';'
            | '→'
            | '⇒'
            | '±'
    )
}

/// 上标化：`x^2` → `x²`（复用 unicodeit 的字形表，避免第二套映射）。
fn sup_of(s: &str) -> String {
    unicodeit::replace(&format!("^{{{s}}}"))
}
