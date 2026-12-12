// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 会话转写导出（IS-17 / X7-01，r34）。
//
// alt-screen 占用终端自身回滚，会话历史只存在于消息表；表又有上限，
// 超限从最旧淘汰。用户在长会话里需要一个不依赖终端行为的逃生通道，
// 且导出内容必须与所见一致——故此处直接序列化落屏消息表，不做二次
// 渲染、摘要或重排。
//
// 全文检索不在本模块：导出解决"带走"，检索解决"找回"。后者见
// `app/search.rs`（IS-17 / X8-04），两者共用同一份角色标签。

use super::*;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;

/// 角色标签：与对话区同形，导出件与检索摘要共用（改文案只改一处）。
pub(super) fn role_tag(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "我",
        MessageRole::Agent => "Airymax",
        MessageRole::System => "系统",
        MessageRole::ToolCall => "工具调用",
        MessageRole::ToolResult => "工具结果",
    }
}

/// 纯函数：消息表 → 纯文本。时间戳与条数取实参，便于用例断言字节。
pub(super) fn render_transcript(messages: &VecDeque<ChatMessage>, stamp: &str) -> String {
    let mut out = String::with_capacity(96 + messages.len() * 128);
    let _ = writeln!(out, "# AirymaxRT 会话转写");
    let _ = writeln!(out, "# 导出时间：{stamp}");
    let _ = writeln!(out, "# 消息条数：{}", messages.len());
    for m in messages {
        let _ = writeln!(out);
        let _ = writeln!(out, "[{}] {}", m.timestamp, role_tag(m.role));
        let _ = writeln!(out, "{}", m.content);
    }
    out
}

/// 目标路径：显式参数优先（支持 `~` 以外的绝对/相对路径），否则落到
/// `$AIRY_HOME/exports/`——与 sessions.json 同根，卸载/备份一处即可带走。
fn target_path(arg: &str, stamp: &str) -> PathBuf {
    if !arg.is_empty() {
        return PathBuf::from(arg);
    }
    let name = format!("agentrt-tui-{stamp}.txt");
    crate::paths::airy_home_path(&["exports", name.as_str()])
}

impl App {
    /// `/export [path]`：把当前会话写成纯文本。写入走同目录临时文件再
    /// rename，半截文件不会被当成可读导出件。
    pub(super) fn cmd_export(&mut self, arg: &str) {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let path = target_path(arg.trim(), &stamp);
        let body = render_transcript(&self.messages, &stamp);
        let note = match write_atomic(&path, body.as_bytes()) {
            Ok(()) => format!("会话已导出：{}（{} 字节）", path.display(), body.len()),
            Err(e) => format!("导出失败：{}（{}）", path.display(), e),
        };
        self.add_message(MessageRole::System, note);
    }
}

/// 落盘：建父目录 → 写 `.tmp-<pid>` → rename。失败不吞，原样回给调用方。
fn write_atomic(path: &std::path::Path, body: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let mut tmp = path.to_path_buf();
    let name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export"),
        std::process::id()
    );
    tmp.set_file_name(name);
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: MessageRole, content: &str, ts: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_string(),
            timestamp: ts.to_string(),
            id: 1,
            turn: 0,
            original_bytes: content.len(),
        }
    }

    #[test]
    fn transcript_keeps_order_and_role_labels() {
        let mut q = VecDeque::new();
        q.push_back(msg(MessageRole::User, "你好", "10:00:01"));
        q.push_back(msg(MessageRole::Agent, "在的", "10:00:02"));
        let out = render_transcript(&q, "2026-12-12 10:00:03");
        assert!(out.starts_with("# AirymaxRT 会话转写\n"), "{out}");
        assert!(out.contains("# 消息条数：2"), "{out}");
        assert!(
            out.find("[10:00:01] 我").unwrap_or(usize::MAX)
                < out.find("[10:00:02] Airymax").unwrap_or(0),
            "导出顺序必须与落屏一致: {out}"
        );
        assert!(out.contains("你好") && out.contains("在的"), "{out}");
    }

    #[test]
    fn explicit_path_wins_over_default() {
        assert_eq!(PathBuf::from("/tmp/a.txt"), target_path("/tmp/a.txt", "x"));
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temporary() {
        let dir = std::env::temp_dir().join(format!("airy-export-{}", std::process::id()));
        let path = dir.join("t.txt");
        let _ = std::fs::remove_dir_all(&dir);
        write_atomic(&path, b"hi").expect("write");
        assert_eq!("hi", std::fs::read_to_string(&path).unwrap_or_default());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert_eq!(1, leftovers.len(), "临时文件未清: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
