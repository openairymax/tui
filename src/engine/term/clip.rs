// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use std::io::{self, IsTerminal, Write};

/// 最小 base64 编码（RFC 4648 标准字母表，含填充）。
///
/// 自实现而不引入依赖：仅 OSC52 一处消费，离线构建不新增第三方包。
pub(super) fn b64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(T[((n >> 18) & 63) as usize]));
        out.push(char::from(T[((n >> 12) & 63) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(T[((n >> 6) & 63) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(T[(n & 63) as usize])
        } else {
            '='
        });
    }
    out
}

/// OSC52 剪贴板序列；编码后超界返回 None（改走平台命令链）。
pub(super) fn osc52(text: &str) -> Option<String> {
    let encoded = b64(text.as_bytes());
    if encoded.len() > crate::budget::MAX_OSC52_ENCODED_LENGTH {
        return None;
    }
    Some(format!("\x1b]52;c;{encoded}\x07"))
}

/// 写入终端控制序列。write/flush 任一失败即视为不可用。
pub(super) fn emit_seq(seq: &str) -> bool {
    let mut out = io::stdout();
    out.write_all(seq.as_bytes()).is_ok() && out.flush().is_ok()
}

/// 会话完成通知（§5.5 #5、§6.7 #4）：按方法表择一投递，返回实际方法。
///
/// 非 TTY 或写入失败返回 None——调用方据此做状态条兜底，绝不假定
/// 通知已送达。方法表与序列生成在 engine/notify，本函数是唯一写出点。
pub(crate) fn notify(title: &str, body: &str) -> Option<super::super::notify::Method> {
    if !io::stdout().is_terminal() {
        return None;
    }
    let method = super::super::notify::detect();
    emit_seq(&super::super::notify::frame(method, title, body)).then_some(method)
}

/// 经平台命令写入剪贴板：逐个尝试，前一个不可用或失败才试下一个。
pub(super) fn platform_copy(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    const CMDS: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(all(unix, not(target_os = "macos")))]
    const CMDS: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    #[cfg(target_os = "windows")]
    const CMDS: &[(&str, &[&str])] = &[
        (
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "[Console]::InputEncoding=[Text.Encoding]::UTF8; $input | Set-Clipboard",
            ],
        ),
        ("clip", &[]),
    ];
    #[cfg(not(any(unix, windows)))]
    const CMDS: &[(&str, &[&str])] = &[];

    CMDS.iter().any(|(cmd, args)| pipe_to(cmd, args, text))
}

/// 把文本经标准输入交给子命令；子命令缺失、写入失败或非零退出均返回假。
fn pipe_to(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut sin| sin.write_all(text.as_bytes()).is_ok());
    wrote && child.wait().is_ok_and(|s| s.success())
}
