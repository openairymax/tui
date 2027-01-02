// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::clip::b64;
use super::*;

use super::*;

#[test]
fn b64_matches_rfc4648_vectors() {
    let cases = [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ];
    for (raw, want) in cases {
        assert_eq!(b64(raw.as_bytes()), want, "raw={raw:?}");
    }
}

#[test]
fn b64_keeps_utf8_bytes() {
    assert_eq!(b64("中".as_bytes()), "5Lit");
}

#[test]
fn osc52_enforces_encoded_budget() {
    let max_src = crate::budget::MAX_OSC52_ENCODED_LENGTH / 4 * 3;
    assert!(osc52(&"a".repeat(max_src)).is_some(), "界内可用");
    assert!(osc52(&"a".repeat(max_src + 3)).is_none(), "超界改走平台链");
}

#[test]
fn empty_text_is_not_copied() {
    assert!(!copy_text(""));
}

/// 测试进程的 stdout 被捕获（非 TTY），通知必须显式失败而非假装送达。
#[test]
fn notify_without_tty_reports_failure() {
    assert!(notify("Airymax", "回合完成").is_none());
}

/// 窗口边界：预算前后 1ms 必须精确落在两侧，且不允许负剩余。
#[test]
fn caps_window_edges_are_exact() {
    let w = CapsWindow {
        started: Instant::now(),
        budget: Duration::from_millis(250),
    };
    let at = |ms| w.started + Duration::from_millis(ms);
    assert!(!w.closed_at(at(0), &AtomicBool::new(false)), "起点未关");
    assert!(!w.closed_at(at(249), &AtomicBool::new(false)), "差 1ms 未关");
    assert!(w.closed_at(at(250), &AtomicBool::new(false)), "到点即关");
    assert!(w.closed_at(at(251), &AtomicBool::new(false)), "过点仍关");
    assert_eq!(w.left_at(at(0)), Duration::from_millis(250));
    assert_eq!(w.left_at(at(100)), Duration::from_millis(150));
    assert_eq!(w.left_at(at(9_999)), Duration::ZERO, "剩余不得为负");
}

/// 取消路径：不等到期，取消标志一到窗口立即关闭。
#[test]
fn caps_window_cancel_closes_early() {
    let w = CapsWindow {
        started: Instant::now(),
        budget: Duration::from_millis(250),
    };
    let stop = AtomicBool::new(false);
    assert!(!w.closed_at(w.started, &stop));
    stop.store(true, Ordering::Relaxed);
    assert!(w.closed_at(w.started, &stop), "取消须先于超时生效");
}

/// 无应答：等待必须按预算返回默认能力，绝不挂住启动路径。
#[test]
fn silent_probe_returns_by_budget() {
    let (_tx, rx) = mpsc::channel::<Caps>();
    let started = Instant::now();
    let caps = await_caps(&rx, Duration::from_millis(30));
    assert_eq!(caps, Caps::default(), "无应答按默认能力");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "等待必须被预算截断"
    );
}

/// 有应答：结论原样交回，不做二次加工。
#[test]
fn probe_reply_is_delivered() {
    let (tx, rx) = mpsc::channel();
    let want = Caps {
        scheme: None,
        sync_output: Some(super::probe::Sync::On),
        kitty: Some(true),
        truecolor: true,
    };
    tx.send(want).expect("接收端仍存活");
    assert_eq!(await_caps(&rx, Duration::from_millis(30)), want);
}
