// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::*;

#[test]
fn boundary_floor_never_splits_multibyte_chars() {
    // ASCII：不超过 max 即可
    assert_eq!(boundary_floor("abc", 10), 3);
    assert_eq!(boundary_floor("abcdef", 4), 4);
    // 汉字 3 字节：截断落在第 2 个汉字中间时回退到前序边界
    assert_eq!(boundary_floor("中中中", 4), 3);
    assert_eq!(boundary_floor("中中中", 5), 3);
    assert_eq!(boundary_floor("中中中", 6), 6);
    // 4 字节 emoji：任何非边界截断回退
    assert_eq!(boundary_floor("\u{1F600}", 2), 0);
    assert_eq!(boundary_floor("\u{1F600}", 4), 4);
    // 空串
    assert_eq!(boundary_floor("", 64), 0);
}

#[test]
fn window_truncation_on_multibyte_char_does_not_panic() {
    // P0-7 复现向量：85 个汉字（255 字节）+ 4 字节 emoji，256 字节
    // 窗口恰好落在 emoji 中间。修复前 `&t[..256]` 在此 panic。
    let body = format!("{}\u{1F600}", "汉".repeat(85));
    let _ = sanitize_reply(&body); // 不 panic 即通过
}

#[test]
fn markers_still_recognized_with_leading_text() {
    // 中文前导 + 标记在窗口内：模式判定不回归，前导随标记入协议段
    let r = sanitize_reply("好的，[MODE:TASK:GCCP]\n先做任务事实确认");
    assert_eq!(r.mode, ModeMarker::TaskGccp);
    assert_eq!(r.body, "先做任务事实确认");
    assert!(r.protocol.contains("[MODE:TASK:GCCP]"));
    assert!(r.protocol.contains("好的，"));

    let r = sanitize_reply("这是中文前导，[MODE:TASK] 开始");
    assert_eq!(r.mode, ModeMarker::Task);
    assert_eq!(r.body, "开始");
}

#[test]
fn marker_outside_window_still_hidden_from_body() {
    // 标记位于判定窗口之外：不触发模式切换，但字面仍从正文剥离
    // （V3.1），剥除位紧随空白一并折叠
    let prefix = "汉".repeat(100); // 300 字节 > 256
    let body = format!("{prefix}[MODE:TASK] 后续内容");
    let r = sanitize_reply(&body);
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, format!("{prefix}后续内容"));
    assert!(r.protocol.contains("[MODE:TASK]"));
}

#[test]
fn unclosed_and_unknown_markers_hidden() {
    // 未闭合：剥至行尾，其后正文保留
    let r = sanitize_reply("[MODE:TASK 未闭合\n真实正文");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "真实正文");
    assert!(r.protocol.contains("[MODE:TASK"));

    // 未知标记：模式回落 Chat，标记本身仍隐藏（修复③）
    let r = sanitize_reply("[MODE:WHAT] 未知标记正文");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "未知标记正文");
    assert!(r.protocol.contains("[MODE:WHAT]"));
}

#[test]
fn empty_and_whitespace_inputs_return_original() {
    let r = sanitize_reply("");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "");
    assert!(r.protocol.is_empty());

    let r = sanitize_reply("   \n\t ");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "   \n\t ");
    assert!(r.protocol.is_empty());
}

#[test]
fn plain_reply_passes_through_untouched() {
    let r = sanitize_reply("普通回复，无任何标记。");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "普通回复，无任何标记。");
    assert!(r.protocol.is_empty());
}

#[test]
fn meta_discourse_before_marker_never_reaches_body() {
    // V3.3：模型解释自身意图的前导元话语随标记入协议段，不进正文
    let r = sanitize_reply("我认为这是一个普通对话问题，所以我将直接回答。[MODE:CHAT] 你好！");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "你好！");
    assert!(r.protocol.contains("我认为这是一个普通对话问题"));
    assert!(r.protocol.contains("[MODE:CHAT]"));
}

#[test]
fn markers_repeated_in_body_are_stripped() {
    // 模型在正文中违规复读协议标记：同样剥离
    let r = sanitize_reply("[MODE:CHAT] 提示：回复请以[MODE:CHAT]开头哦");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "提示：回复请以开头哦");
    assert_eq!(r.protocol.matches("[MODE:CHAT]").count(), 2);
}

#[test]
fn bracket_head_without_mode_is_body() {
    // 正文以非协议方括号开头：原样保留，不误剥
    let r = sanitize_reply("[注意] 这是正文内容");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "[注意] 这是正文内容");
    assert!(r.protocol.is_empty());
}

#[test]
fn replies_are_terminal_escape_free() {
    // §5.5 #8：正文与协议段都不得残留可被终端解释的序列
    let r = sanitize_reply("\x1b]0;pwned\x07[MODE:CHAT]\x1b[2J真实正文");
    assert_eq!(r.mode, ModeMarker::Chat);
    assert_eq!(r.body, "真实正文");
    assert!(!r.protocol.contains('\x1b'));
}

/* ---- StreamSanitizer ---- */

fn feed_all(s: &mut StreamSanitizer, chunks: &[&str]) -> String {
    let mut clean = String::new();
    for c in chunks {
        let (part, _) = s.feed(c);
        clean.push_str(&part);
    }
    clean
}

#[test]
fn stream_well_formed_marker_never_revealed() {
    // V3.1：合规模型输出在流式中间态零标记渲染
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["[MODE:", "TASK]", " 步骤一：分析", "问题"]);
    assert_eq!(clean, "步骤一：分析问题");
    assert_eq!(s.protocol_buf, "[MODE:TASK]");
}

#[test]
fn stream_marker_split_across_chunks() {
    // 标记跨 chunk 切分：悬挂缓冲后正确剥离，正文无残留
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["[MO", "DE:CHA", "T] 你好", "呀"]);
    assert_eq!(clean, "你好呀");
    assert_eq!(s.protocol_buf, "[MODE:CHAT]");
}

#[test]
fn stream_unknown_marker_hidden() {
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["[MODE:WHAT] 未知", "标记正文"]);
    assert_eq!(clean, "未知标记正文");
    assert!(s.protocol_buf.contains("[MODE:WHAT]"));
}

#[test]
fn stream_leading_text_then_marker() {
    // 前导客套放行（已上屏不可回撤），正文中的标记仍实时剥离
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["好的 ", "[MODE:CHAT] 我们", "聊聊"]);
    assert_eq!(clean, "好的 我们聊聊");
    assert_eq!(s.protocol_buf, "[MODE:CHAT]");
}

#[test]
fn stream_bracket_head_is_body() {
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["[注", "意] 正文", "继续"]);
    assert_eq!(clean, "[注意] 正文继续");
    assert!(s.protocol_buf.is_empty());
}

#[test]
fn stream_marker_repeated_in_body_hidden() {
    // 剥除位紧随空白折叠：流式与非流式（strip_mode_segments）同语义
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["回答正文 [MODE:CHAT]", " 后续"]);
    assert_eq!(clean, "回答正文 后续");
    assert_eq!(s.protocol_buf, "[MODE:CHAT]");
}

#[test]
fn stream_strips_control_sequences_across_chunks() {
    // 控制序列被 SSE 块边界切开：净化相位须跨块保持
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["\x1b]0;t", "\x07正文", "\x1b[3", "1m红"]);
    assert_eq!(clean, "正文红");
}

#[test]
fn stream_reset_clears_state() {
    let mut s = StreamSanitizer::new();
    let _ = feed_all(&mut s, &["[MODE:TASK] 正文"]);
    s.reset();
    let clean = feed_all(&mut s, &["新一轮", "正常正文"]);
    assert_eq!(clean, "新一轮正常正文");
    assert!(s.protocol_buf.is_empty());
}

#[test]
fn stream_unclosed_residue_stripped_to_line_end() {
    let mut s = StreamSanitizer::new();
    let clean = feed_all(&mut s, &["[MODE:TASK 未闭合\n", "真实正文"]);
    assert_eq!(clean, "真实正文");
    assert!(s.protocol_buf.contains("[MODE:TASK"));
}
