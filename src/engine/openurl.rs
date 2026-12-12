// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 链接打开（0.1.21 IS-16 / X5-11b）：把对话区里点中的 http(s) 地址交给系统
// 默认处理器。
//
// 安全边界（这不是「顺手加个 xdg-open」）：
//   ① 只接受 http/https 绝对地址——`file:`/`javascript:`/`data:` 等协议
//      一律拒绝，模型输出无法把本地文件或脚本交给处理器；
//   ② 逐字节拒绝空白与控制字符，因此地址既不能拆成多个 argv，也不能
//      夹带终端转义；
//   ③ 不经 shell：Linux/macOS 直接 exec 打开器，Windows 走 rundll32 的
//      协议处理器。没有任何「拼命令行」的环节，注入面为零；
//   ④ spawn 后不等待——浏览器存活期与 TUI 进程无关，打开成功与否只按
//      「能否 exec」判定，不猜浏览器的后续行为。

use std::io::{Error, ErrorKind};
use std::process::{Command, Stdio};

/// 地址长度上限：远超一屏可见量的地址既不可核对也不该点开。
pub(crate) const MAX_URL_BYTES: usize = 2048;

/// 是否可交给系统打开。纯函数，可脱终端单测。
pub(crate) fn openable(url: &str) -> bool {
    if url.len() > MAX_URL_BYTES {
        return false;
    }
    let rest = match url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    {
        Some(rest) => rest,
        None => return false,
    };
    // 主机段必须存在：`http://` 与 `http:///path` 都不是可打开的目标。
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return false;
    }
    // 空白与控制字符（含 DEL）一律拒绝：地址是单个 argv，不能含分隔。
    url.bytes().all(|b| b > 0x20 && b != 0x7f)
}

/// 交给系统默认处理器。`Err` 只表示无法启动打开器或地址不被接受。
pub(crate) fn open(url: &str) -> std::io::Result<()> {
    if !openable(url) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "只允许 http/https 地址",
        ));
    }
    let mut cmd = opener();
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().map(|_| ())
}

/// 平台默认打开器。三端各自直接 exec，不经 shell。
#[cfg(target_os = "linux")]
fn opener() -> Command {
    Command::new("xdg-open")
}

#[cfg(target_os = "macos")]
fn opener() -> Command {
    Command::new("open")
}

#[cfg(target_os = "windows")]
fn opener() -> Command {
    let mut c = Command::new("rundll32.exe");
    c.arg("url.dll,FileProtocolHandler");
    c
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn opener() -> Command {
    Command::new("xdg-open")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_http_and_https() {
        assert!(openable("http://example.com"));
        assert!(openable("https://example.com/a?b=1#c"));
        assert!(openable("https://例子.中国/路径"), "国际化域名同为合法目标");
    }

    #[test]
    fn rejects_non_web_schemes() {
        for raw in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<b>x",
            "ftp://example.com",
            "mailto:a@b.c",
            "/usr/bin/ls",
            "",
        ] {
            assert!(!openable(raw), "不得放行 {raw:?}");
        }
    }

    #[test]
    fn rejects_addresses_without_a_host() {
        assert!(!openable("http://"));
        assert!(!openable("https:///path"));
        assert!(!openable("https://?q=1"));
    }

    #[test]
    fn rejects_separators_and_control_bytes() {
        assert!(!openable("https://example.com/a b"), "空白会拆成两个 argv");
        assert!(!openable("https://example.com/\u{1b}]0;pwn"), "终端转义不得入内");
        assert!(!openable("https://example.com/\n"), "换行不得入内");
        assert!(!openable("https://example.com/\u{7f}"));
    }

    #[test]
    fn rejects_overlong_addresses() {
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_BYTES));
        assert!(!openable(&long));
    }

    #[test]
    fn open_reports_the_rejection_instead_of_spawning() {
        let err = open("file:///etc/passwd").expect_err("非 web 协议必须失败");
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}
