// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

fn at(expr: &str, x: f64) -> f64 {
    let prn = compile(expr).expect("应可编译");
    eval(&prn, x).expect("应可求值")
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

#[test]
fn arithmetic_precedence() {
    near(at("1 + 2 * 3", 0.0), 7.0);
    near(at("(1 + 2) * 3", 0.0), 9.0);
    near(at("2 ^ 3 ^ 2", 0.0), 512.0);
    near(at("10 % 3", 0.0), 1.0);
}

#[test]
fn unary_minus_binds_below_power() {
    near(at("-2 ^ 2", 0.0), -4.0);
    near(at("2 ^ -1", 0.0), 0.5);
    near(at("-3 + 1", 0.0), -2.0);
}

#[test]
fn whitelist_functions() {
    near(at("sin(0)", 0.0), 0.0);
    near(at("cos(0)", 0.0), 1.0);
    near(at("sqrt(9)", 0.0), 3.0);
    near(at("abs(-4)", 0.0), 4.0);
    near(at("ln(e)", 0.0), 1.0);
    near(at("log(1000)", 0.0), 3.0);
    near(at("floor(1.7)", 0.0), 1.0);
    near(at("ceil(1.2)", 0.0), 2.0);
    near(at("round(1.5)", 0.0), 2.0);
    near(at("sign(-9)", 0.0), -1.0);
    near(at("min(3, 5)", 0.0), 3.0);
    near(at("max(3, 5)", 0.0), 5.0);
    near(at("pow(2, 10)", 0.0), 1024.0);
    near(at("atan2(0, 1)", 0.0), 0.0);
    near(at("cbrt(27)", 0.0), 3.0);
    near(at("exp(0)", 0.0), 1.0);
}

#[test]
fn constants_and_variable() {
    near(at("pi", 0.0), std::f64::consts::PI);
    near(at("tau", 0.0), std::f64::consts::TAU);
    near(at("x * 2", 21.0), 42.0);
    near(at("sin(x)", std::f64::consts::FRAC_PI_2), 1.0);
}

#[test]
fn nested_calls_are_supported() {
    near(at("sqrt(abs(-16))", 0.0), 4.0);
    near(at("max(min(1, 2), 3)", 0.0), 3.0);
}

#[test]
fn scientific_literal_is_accepted() {
    near(at("1e3", 0.0), 1000.0);
    near(at("1.5e-2", 0.0), 0.015);
}

#[test]
fn unknown_identifier_is_rejected() {
    assert!(compile("system(\"ls\")").is_err());
    assert!(compile("x + y").is_err());
    assert!(compile("sin x").is_err());
    assert!(compile("").is_err());
}

#[test]
fn malformed_syntax_is_rejected() {
    assert!(compile("1 +").is_err());
    assert!(compile("(1").is_err());
    assert!(compile("1)").is_err());
    assert!(compile("min(1,)").is_err());
    assert!(compile("1 2").is_err());
    assert!(compile("$x").is_err());
}

#[test]
fn deep_nesting_is_rejected() {
    let deep = format!("{}1{}", "(".repeat(40), ")".repeat(40));
    assert!(compile(&deep).is_err(), "深度 40 应超限");
    let ok = format!("{}1{}", "(".repeat(8), ")".repeat(8));
    assert!(compile(&ok).is_ok(), "深度 8 应通过");
}

#[test]
fn long_expression_is_rejected() {
    let long = vec!["1"; MAX_TOKS + 10].join("+");
    assert!(compile(&long).is_err(), "记号数超限应失败");
}

#[test]
fn domain_errors_are_not_values() {
    let prn = compile("sqrt(x)").expect("可编译");
    assert!(eval(&prn, -1.0).is_err(), "sqrt(-1) 非有限，应不可求值");
    let div = compile("1 / x").expect("可编译");
    assert!(eval(&div, 0.0).is_err(), "1/0 非有限，应不可求值");
}

#[test]
fn evaluation_is_pure_and_repeatable() {
    let prn = compile("x ^ 2 + 2 * x + 1").expect("可编译");
    let a = eval(&prn, 3.0).expect("可求值");
    let b = eval(&prn, 3.0).expect("可求值");
    assert_eq!(a, b);
    near(a, 16.0);
}
