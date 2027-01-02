// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// markdown 数学前置层（0.1.18 W6，§5 W6「数学」项）。
//
// 两层职责，彼此独立：
//
//   normalize —— 定界符归一。CommonMark 把 `\(` 当转义序列吃掉（`(` 属 ASCII
//   标点，反斜杠转义优先于一切），`\(...\)` / `\[...\]` 因此永远到不了解析器。
//   本层在解析前把它们改写为解析器唯一认识的 `$...$` / `$$...$$`；代码围栏、
//   行内代码、缩进代码块内的反斜杠原样保留（改写代码区会损坏源码显示）。
//
//   degrade —— LaTeX → 终端线性表达式。受限符号表，不引入排版引擎；产物交给
//   unicodeit 升格为 Unicode 上下标字形。
//
// 铁律：degrade 的产物绝不含反斜杠。无法识别的命令一律丢弃反斜杠只留名字，
// 绝不把 LaTeX 源码原样透到屏幕上。
//
// unicodeit 接入前提（一手取证 unicodeit 0.2.1 src/naive_replace.rs）：其
// REPLACEMENTS 是朴素子串替换且无词边界，`\l`→`ł` 会命中 `\log` 前缀而损坏
// 结果。全表扫描确认其中唯一不含反斜杠的键是 `-`→`−`，故**仅当输入无反斜杠
// 时**调用它：此时全部反斜杠锚定规则（pass 1/2/3/7）结构性不触发，只剩
// `-`→`−` 与上下标字形展开。这正是本层先自行消化掉全部反斜杠、再交给它的
// 原因，也是本层存在的主要理由。

mod degrade;
mod norm;
mod sym;

pub(super) use degrade::degrade;
pub(super) use norm::norm_src;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_rewrites_inline_paren_delims() {
        assert_eq!(norm_src("前 \\(a+b\\) 后"), "前 $a+b$ 后");
    }

    #[test]
    fn norm_rewrites_display_bracket_delims() {
        assert_eq!(norm_src("\\[x^2\\]"), "$$x^2$$");
    }

    #[test]
    fn norm_keeps_fenced_code_untouched() {
        let out = norm_src("```\n\\(x\\)\n```\n\\(y\\)");
        assert!(out.contains("\\(x\\)"), "围栏内被改写: {out}");
        assert!(out.ends_with("$y$"), "围栏外未改写: {out}");
    }

    #[test]
    fn norm_keeps_inline_code_untouched() {
        assert_eq!(norm_src("`\\(x\\)` 与 \\(y\\)"), "`\\(x\\)` 与 $y$");
    }

    #[test]
    fn norm_keeps_indented_code_untouched() {
        let out = norm_src("段落\n\n    \\(x\\)\n");
        assert!(out.contains("\\(x\\)"), "缩进代码块被改写: {out}");
    }

    #[test]
    fn norm_ignores_unpaired_delim() {
        assert_eq!(norm_src("孤立的 \\( 符号"), "孤立的 \\( 符号");
    }

    #[test]
    fn norm_ignores_escaped_backslash() {
        assert_eq!(norm_src("\\\\(x\\\\)"), "\\\\(x\\\\)");
    }

    #[test]
    fn degrade_frac_uses_slash() {
        assert_eq!(degrade("\\frac{a}{b}"), "a/b");
        assert_eq!(degrade("\\frac{a+b}{c}"), "(a+b)/c");
    }

    #[test]
    fn degrade_sqrt_uses_radical() {
        assert_eq!(degrade("\\sqrt{x}"), "√x");
        assert_eq!(degrade("\\sqrt[3]{x}"), "³√x");
    }

    #[test]
    fn degrade_promotes_sub_super_to_glyphs() {
        assert_eq!(degrade("x^2"), "x²");
        assert_eq!(degrade("a_1"), "a₁");
        assert_eq!(degrade("x^n"), "xⁿ");
    }

    #[test]
    fn degrade_sum_with_limits() {
        assert_eq!(degrade("\\sum_{i=1}^{n}"), "∑ᵢ₌₁ⁿ");
        assert_eq!(degrade("\\int_0^1"), "∫₀¹");
    }

    #[test]
    fn degrade_greek_and_operators() {
        assert_eq!(degrade("\\alpha + \\beta"), "α + β");
        assert_eq!(degrade("a \\times b"), "a × b");
        assert_eq!(degrade("x \\leq y"), "x ≤ y");
        assert_eq!(degrade("A \\subseteq B"), "A ⊆ B");
    }

    #[test]
    fn degrade_keeps_function_names_intact() {
        assert_eq!(degrade("\\log x"), "log x");
        assert_eq!(degrade("\\ln x"), "ln x");
        assert_eq!(degrade("\\sin^2 x"), "sin² x");
    }

    #[test]
    fn degrade_drops_left_right() {
        assert_eq!(degrade("\\left( \\frac{a}{b} \\right)"), "( a/b )");
    }

    #[test]
    fn degrade_handles_text_and_operatorname() {
        assert_eq!(degrade("\\text{for all}"), "for all");
        assert_eq!(degrade("\\operatorname{argmax}_{x} f(x)"), "argmaxₓ f(x)");
    }

    #[test]
    fn degrade_handles_matrix_and_binom() {
        assert_eq!(degrade("\\binom{n}{k}"), "C(n,k)");
        assert_eq!(degrade("\\pmod{m}"), "(mod m)");
        let m = degrade("\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}");
        assert_eq!(m, "a   b  ;  c   d");
    }

    #[test]
    fn degrade_applies_combining_accents() {
        assert_eq!(degrade("\\hat{x}"), "x\u{302}");
        assert_eq!(degrade("\\bar{y}"), "y\u{305}");
        assert_eq!(degrade("\\vec{v}"), "v\u{20d7}");
    }

    #[test]
    fn degrade_never_leaks_backslash() {
        let cases = [
            "\\frac{\\alpha_1}{\\sqrt{x}}",
            "\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}",
            "\\hat{x} \\cdot \\bar{y}",
            "\\unknowncmd{a} \\left[ \\int_0^1 f \\right]",
            "\\operatorname{argmax}_{x} f(x)",
            "\\binom{n}{k} \\pmod{m}",
            "\\sum_{i=1}^{n} \\frac{1}{i^2} \\to \\infty",
            "\\textcolor{red}{x} \\tag{1} \\label{eq}",
            "\\overset{def}{=} \\quad \\therefore",
            "\\left\\{ x \\in \\mathbb{R} \\mid x > 0 \\right\\}",
        ];
        for case in cases {
            let out = degrade(case);
            assert!(!out.contains('\\'), "残留反斜杠: {case} -> {out}");
        }
    }

    #[test]
    fn degrade_is_idempotent_on_plain_text() {
        assert_eq!(degrade("plain text 123"), "plain text 123");
    }
}
