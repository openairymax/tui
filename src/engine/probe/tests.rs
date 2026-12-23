// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

#[test]
fn osc11_four_digit_channels() {
    let raw = b"\x1b]11;rgb:1a1a/2626/3333\x07";
    assert_eq!(parse_osc11(raw), Some((26, 38, 51)));
}

#[test]
fn osc11_single_digit_expands_nibble() {
    assert_eq!(parse_osc11(b"\x1b]11;rgb:f/f/f\x07"), Some((255, 255, 255)));
    assert_eq!(parse_osc11(b"\x1b]11;rgb:0/8/0\x07"), Some((0, 136, 0)));
}

#[test]
fn osc11_st_terminated() {
    let raw = b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\";
    assert_eq!(parse_osc11(raw), Some((255, 255, 255)));
}

#[test]
fn osc11_missing_segments_default_to_zero() {
    assert_eq!(parse_osc11(b"\x1b]11;rgb:2020\x07"), Some((32, 0, 0)));
}

#[test]
fn osc11_rejects_malformed() {
    assert_eq!(parse_osc11(b"\x1b]11;rgb:xyz\x07"), None);
    assert_eq!(parse_osc11(b"\x1b]11;rgb:12345/0/0\x07"), None);
    assert_eq!(parse_osc11(b"\x1b]11;rgb:\x07"), None);
    assert_eq!(parse_osc11(b"no answer"), None);
}

#[test]
fn dec997_scheme_replies() {
    assert_eq!(parse_scheme(b"\x1b[?997;1n"), Some(Scheme::Dark));
    assert_eq!(parse_scheme(b"\x1b[?997;2n"), Some(Scheme::Light));
    assert_eq!(parse_scheme(b"\x1b[?997;3n"), None);
    assert_eq!(parse_scheme(b"\x1b[?997;1"), None);
    assert_eq!(parse_scheme(b"\x1b[?997;"), None);
}

#[test]
fn classify_boundary_is_half_luma() {
    assert_eq!(classify((128, 128, 128)), Scheme::Light);
    assert_eq!(classify((127, 127, 127)), Scheme::Dark);
    assert_eq!(classify((250, 249, 245)), Scheme::Light);
    assert_eq!(classify((20, 20, 19)), Scheme::Dark);
}

#[test]
fn osc11_outranks_dec997() {
    let raw = b"\x1b[?997;2n\x1b]11;rgb:1414/1414/1313\x07";
    let got = caps(raw);
    assert_eq!(got.scheme, Some((Scheme::Dark, Src::Osc11)));
}

#[test]
fn dec997_is_used_without_osc11() {
    let got = caps(b"\x1b[?997;2n");
    assert_eq!(got.scheme, Some((Scheme::Light, Src::Dec997)));
    assert_eq!(caps(b"noise").scheme, None);
}

#[test]
fn decrqm_2026_states() {
    assert_eq!(parse_sync(b"\x1b[?2026;1$y"), Some(Sync::On));
    assert_eq!(parse_sync(b"\x1b[?2026;2$y"), Some(Sync::Off));
    assert_eq!(parse_sync(b"\x1b[?2026;3$y"), Some(Sync::On));
    assert_eq!(parse_sync(b"\x1b[?2026;4$y"), Some(Sync::Off));
    assert_eq!(
        parse_sync(b"\x1b[?2026;0$y"),
        Some(Sync::Unsupported),
        "未识别即不支持"
    );
    assert_eq!(parse_sync(b"\x1b[?2026;1n"), None);
    assert_eq!(parse_sync(b"\x1b[?2026;"), None);
    assert_eq!(parse_sync(b"noise"), None);
}

/// 包裹判定：支持（无论开关状态）即可用；未识别与未知均不可用。
#[test]
fn sync_usable_only_when_supported() {
    let of = |state| Caps {
        sync_output: state,
        ..Caps::default()
    };
    assert!(of(Some(Sync::On)).sync_usable());
    assert!(of(Some(Sync::Off)).sync_usable());
    assert!(!of(Some(Sync::Unsupported)).sync_usable());
    assert!(!of(None).sync_usable());
}

/// 三分支状态机：未识别 / 已设置 / 已重置各归其位。
#[test]
fn decrqm_2026_branch_thirds() {
    assert_eq!(sync_state(b"0$y"), Some(Sync::Unsupported));
    assert_eq!(sync_state(b"1$y"), Some(Sync::On));
    assert_eq!(sync_state(b"2$y"), Some(Sync::Off));
    assert_eq!(sync_state(b"9$y"), None, "未定义取值不得归类");
}

#[test]
fn decrqm_skips_malformed_occurrence() {
    assert_eq!(parse_sync(b"\x1b[?2026;x\x1b[?2026;2$y"), Some(Sync::Off));
}

/// 四分支表驱动：不支持 / 支持且开 / 支持但关 / 窗口结束无应答。
///
/// 无应答必须停在「未知」，不得被压成「不支持」——两者对上层是不同
/// 的事实，混同会让健康面板谎报终端的真实能力。
#[test]
fn decrqm_2026_four_branch_table() {
    let cases: [(&[u8], Option<Sync>); 4] = [
        (b"\x1b[?2026;0$y", Some(Sync::Unsupported)),
        (b"\x1b[?2026;1$y", Some(Sync::On)),
        (b"\x1b[?2026;2$y", Some(Sync::Off)),
        (b"", None),
    ];
    for (raw, want) in cases {
        assert_eq!(parse_sync(raw), want, "回包 {raw:?}");
    }
}

/// 整个探测窗口无任何回包时，逐字段停在未知（真彩除外，它来自环境）。
///
/// 这里直接喂空窗口给三个解析器而不经 `caps`，避免把宿主环境里的
/// 覆盖变量误当成被测行为。
#[test]
fn silent_window_keeps_probe_fields_unknown() {
    let empty: &[u8] = b"";
    assert_eq!(scheme_of(empty), None, "明暗不得凭默认猜测");
    assert_eq!(parse_sync(empty), None, "同步输出不得当作不支持");
    assert_eq!(parse_kitty(empty), None, "键盘协议不得当作不支持");
    let unknown = Caps {
        scheme: None,
        sync_output: None,
        kitty: None,
        truecolor: false,
    };
    assert_eq!(unknown.dark(), None, "布尔投影须保持未知");
}

#[test]
fn kitty_flags_reply_marks_support() {
    assert_eq!(parse_kitty(b"\x1b[?1u"), Some(true));
    assert_eq!(parse_kitty(b"\x1b[?0u"), Some(true));
    assert_eq!(parse_kitty(b"\x1b[?1n"), None);
    assert_eq!(parse_kitty(b"\x1b[?u"), None);
    assert_eq!(parse_kitty(b"noise"), None);
}

#[test]
fn truecolor_follows_env_evidence() {
    assert!(env_truecolor(|_| Some("truecolor".to_string())));
    assert!(env_truecolor(|k| (k == "COLORTERM").then(|| "24BIT".into())));
    assert!(!env_truecolor(|k| (k == "COLORTERM").then(|| "yes".into())));
    assert!(env_truecolor(
        |k| (k == "TERM").then(|| "xterm-direct".into())
    ));
    assert!(!env_truecolor(
        |k| (k == "TERM").then(|| "xterm-256color".into())
    ));
    assert!(!env_truecolor(|_| None));
}

/// 真彩证据二者其一即可：OSC11 的 24 位通道回包同样成立。
#[test]
fn osc11_reply_counts_as_truecolor_evidence() {
    let light = b"\x1b]11;rgb:ffff/ffff/ffff\x07";
    assert!(truecolor_ev(light, |_| None), "OSC11 回包即证据");
    assert!(!truecolor_ev(b"", |_| None), "无证据按 256 色");
    assert!(truecolor_ev(b"", |k| (k == "COLORTERM").then(|| "truecolor".into())));
}

/// 真彩与 kitty 两问必须同帧发出：缺任一都得不到完整结论。
#[test]
fn truecolor_and_kitty_probes_go_out_together() {
    let mut sink = Sink::default();
    assert!(send_query(&mut sink).is_ok());
    let sent = &sink.writes[0];
    assert!(sent.windows(6).any(|w| w == b"\x1b]11;?"), "OSC11 问");
    assert!(sent.windows(4).any(|w| w == b"\x1b[?u"), "kitty 问");
}

#[test]
fn caps_merges_every_evidence_source() {
    let raw = b"\x1b[?997;1n\x1b[?2026;2$y\x1b[?1u\x1b]11;rgb:1414/1414/1313\x07";
    let got = caps(raw);
    assert_eq!(got.scheme, Some((Scheme::Dark, Src::Osc11)));
    assert_eq!(got.sync_output, Some(Sync::Off));
    assert_eq!(got.kitty, Some(true));
    assert_eq!(got.dark(), Some(true));
    assert_eq!(Caps::default().dark(), None, "未探明时不得猜测明暗");
}

/// dark 是背景色的布尔投影：亮底为浅色，暗底为深色。
#[test]
fn background_colour_derives_dark_flag() {
    let light = merge(b"\x1b]11;rgb:ffff/ffff/ffff\x07");
    assert_eq!(light.dark(), Some(false), "亮底应为浅色");
    let dark = merge(b"\x1b]11;rgb:0000/0000/0000\x07");
    assert_eq!(dark.dark(), Some(true), "暗底应为深色");
}

/// 同帧三项回包合并为一份结论：各字段独立落位，互不覆盖。
#[test]
fn three_probes_merge_into_one_caps() {
    let raw = b"\x1b]11;rgb:1414/1414/1313\x07\x1b[?997;2n\x1b[?2026;1$y\x1b[?1u";
    let got = merge(raw);
    assert_eq!(got.scheme, Some((Scheme::Dark, Src::Osc11)), "OSC11 优先");
    assert_eq!(got.sync_output, Some(Sync::On));
    assert_eq!(got.kitty, Some(true));
    assert!(got.truecolor, "OSC11 回包即真彩证据");
}

#[test]
fn query_frame_asks_every_probe_in_order() {
    let parts = ["\x1b]11;?", "\x1b[?996n", "\x1b[?2026$p", "\x1b[?u"];
    let at: Vec<usize> = parts
        .iter()
        .map(|p| QUERY.find(p).expect("查询帧必须含全部四问"))
        .collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "查询顺序必须固定");
    assert_eq!(QUERY.lines().count(), 1, "查询帧不得含换行");
}

/// 可控写端：`fail` 为剩余失败次数，`writes` 记录每次成功的整段写入。
#[derive(Default)]
struct Sink {
    fail: usize,
    writes: Vec<Vec<u8>>,
    flushes: usize,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fail > 0 {
            self.fail -= 1;
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        self.writes.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

/// 首写成功：逐字节等于查询帧，且以一次冲刷收尾。
#[test]
fn send_query_writes_exact_frame() {
    let mut sink = Sink::default();
    assert!(send_query(&mut sink).is_ok());
    assert_eq!(sink.writes, vec![QUERY.as_bytes().to_vec()]);
    assert_eq!(sink.flushes, 1);
}

/// 首写失败：整帧重试一次并成功，重试内容与首帧逐字节一致。
#[test]
fn send_query_retries_once_after_error() {
    let mut sink = Sink {
        fail: 1,
        ..Sink::default()
    };
    assert!(send_query(&mut sink).is_ok());
    assert_eq!(sink.writes.len(), 1, "失败一次后仅成功一次");
    assert_eq!(sink.writes[0], QUERY.as_bytes());
    assert_eq!(sink.flushes, 1);
}

/// 持续失败：只重试一次即上抛，由调用方降级为默认能力。
#[test]
fn send_query_gives_up_after_one_retry() {
    let mut sink = Sink {
        fail: 2,
        ..Sink::default()
    };
    assert!(send_query(&mut sink).is_err());
    assert!(sink.writes.is_empty());
    assert_eq!(sink.flushes, 0);
}

#[test]
fn single_reply_frame_yields_all_caps() {
    let reply = b"\x1b]11;rgb:0000/0000/0000\x07\x1b[?997;1n\x1b[?2026;1$y\x1b[?1u";
    let got = caps(reply);
    assert_eq!(got.scheme, Some((Scheme::Dark, Src::Osc11)));
    assert_eq!(got.sync_output, Some(Sync::On));
    assert_eq!(got.kitty, Some(true));
}

#[test]
fn default_caps_keep_every_field_unknown() {
    let got = Caps::default();
    assert_eq!(got.scheme, None);
    assert_eq!(got.sync_output, None);
    assert_eq!(got.kitty, None);
    assert!(!got.truecolor);
    assert_eq!(got.dark(), None);
}

#[test]
fn env_override_wins_over_probe() {
    let vars = |k: &str| {
        Some(
            match k {
                "AIRY_TUI_CAPS_SYNC_OUTPUT" => "1",
                "AIRY_TUI_CAPS_TRUECOLOR" => "ON",
                "AIRY_TUI_CAPS_KITTY" => "0",
                "AIRY_TUI_CAPS_DARK" => "light",
                _ => return None,
            }
            .to_string(),
        )
    };
    let base = Caps {
        scheme: Some((Scheme::Dark, Src::Osc11)),
        sync_output: Some(Sync::Off),
        kitty: Some(true),
        truecolor: false,
    };
    let got = base.override_env(vars);
    assert_eq!(got.sync_output, Some(Sync::On), "显式覆盖必须压过探测结论");
    assert_eq!(got.kitty, Some(false));
    assert!(got.truecolor);
    assert_eq!(got.scheme, Some((Scheme::Light, Src::Env)));
    assert_eq!(got.dark(), Some(false));
}

#[test]
fn env_override_is_partial_and_lenient() {
    let vars = |k: &str| (k == "AIRY_TUI_CAPS_KITTY").then(|| "yes".to_string());
    let base = Caps {
        sync_output: Some(Sync::On),
        ..Caps::default()
    };
    let got = base.override_env(vars);
    assert_eq!(got.sync_output, Some(Sync::On), "缺失的覆盖项保持原值");
    assert_eq!(got.kitty, None, "非法取值不得当作关闭");
    assert_eq!(got.scheme, None);
}
