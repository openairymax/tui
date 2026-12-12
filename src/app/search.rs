// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 会话全文检索（IS-17 / X8-04）。
//
// 消息表是屏幕上唯一的会话记录，alt-screen 又占走终端自身回滚：导出解决
// 「带走」，本模块解决「找回」。检索面直接扫落屏消息表（含工具调用与结果），
// 不另建倒排索引——表上限 2,000 条、单条 64KiB 折叠，一次全表子串扫描最坏
// 几 MB；另建索引只会多一份可能与消息表不同步的真相源。
//
// 大小写折叠只做 ASCII：`to_ascii_lowercase` 逐字节等长，命中偏移可直接映射
// 回原文；Unicode 大小写折叠会改变字节长度（`İ` / `ß` 一类），偏移随即错位，
// 故非 ASCII 段按精确匹配——CJK 无大小写，实际不受影响。

use super::*;
use crate::app::export::role_tag;
use std::collections::VecDeque;

/// 单条命中：只留定位与摘要，正文仍在消息表里（不复制，长会话不翻倍内存）。
pub struct Hit {
    pub id: u64,
    pub role: MessageRole,
    pub stamp: String,
    /// 本条消息内的命中次数（同一消息可能多处命中）。
    pub matches: u32,
    /// 命中处上下文（单行，两侧溢出处标 …）。
    pub snippet: String,
}

/// 命中处上下文：前 14 字、后 44 字，换行/制表压成空格。
fn snippet_of(text: &str, at: usize) -> String {
    const BEFORE: usize = 14;
    const AFTER: usize = 44;
    let start = text[..at]
        .char_indices()
        .rev()
        .nth(BEFORE)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let end = text[at..]
        .char_indices()
        .nth(AFTER)
        .map(|(i, _)| at + i)
        .unwrap_or(text.len());
    let mut out = String::with_capacity(end - start + 4);
    if start > 0 {
        out.push('…');
    }
    for ch in text[start..end].chars() {
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    if end < text.len() {
        out.push('…');
    }
    out
}

/// 全表扫描：按消息顺序返回命中（不排序、不重排），空关键词返回空表。
pub(super) fn scan(messages: &VecDeque<ChatMessage>, needle: &str) -> Vec<Hit> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    let needle_lower = needle.to_ascii_lowercase();
    let mut hits = Vec::new();
    for m in messages {
        let hay = m.content.to_ascii_lowercase();
        let Some(first) = hay.find(&needle_lower) else {
            continue;
        };
        hits.push(Hit {
            id: m.id,
            role: m.role,
            stamp: m.timestamp.clone(),
            matches: hay.matches(&needle_lower).count() as u32,
            snippet: snippet_of(&m.content, first),
        });
    }
    hits
}

impl App {
    /// `/find [关键词]`：带参数重开检索并跳到首处；不带参数在命中内前进一处。
    pub(super) fn cmd_find(&mut self, arg: &str) {
        let arg = arg.trim();
        let step = if !arg.is_empty() {
            self.search_needle = arg.to_string();
            self.search_hits = scan(&self.messages, arg);
            self.search_at = 0;
            0
        } else if self.search_needle.is_empty() {
            self.toast("用法：/find <关键词>；再次 /find 跳到下一处");
            return;
        } else {
            1
        };
        if self.search_hits.is_empty() {
            let note = format!("未找到「{}」", self.search_needle);
            self.toast(note);
            return;
        }
        self.show_hit(step);
    }

    /// 命中游标步进（焦点视图内 n/p 调用，循环）。
    pub fn find_step(&mut self, forward: bool) {
        if self.search_hits.is_empty() {
            self.toast("当前没有检索结果；先 /find <关键词>");
            return;
        }
        let n = self.search_hits.len();
        self.show_hit(if forward { 1 } else { n - 1 });
    }

    /// 打开第 `step` 个命中（相对当前游标）：焦点视图定位到该消息并滚到命中行。
    fn show_hit(&mut self, step: usize) {
        let n = self.search_hits.len();
        if n == 0 {
            return;
        }
        self.search_at = (self.search_at + step) % n;
        let Some(hit) = self.search_hits.get(self.search_at) else {
            return;
        };
        let (id, role, stamp, matches, snippet) = (
            hit.id,
            hit.role,
            hit.stamp.clone(),
            hit.matches,
            hit.snippet.clone(),
        );
        let Some(msg) = self.messages.iter().find(|m| m.id == id).cloned() else {
            // 消息已被上限淘汰：命中表与消息表重新同源，不指向已不存在的行
            self.search_hits = scan(&self.messages, &self.search_needle);
            self.search_at = 0;
            self.toast("命中消息已被会话上限淘汰，检索结果已刷新");
            return;
        };
        self.focus_msg = Some(msg);
        self.focus_scroll = 0;
        self.focus_anchor = Some(self.search_needle.clone());
        self.active_panel = ActivePanel::Focus;
        let note = format!(
            "「{}」{}/{} · {} {} · 本条 {} 次 · {} · n/p 跳转",
            self.search_needle,
            self.search_at + 1,
            n,
            stamp,
            role_tag(role),
            matches,
            snippet
        );
        self.toast(note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: u64, role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_string(),
            timestamp: format!("10:00:{id:02}"),
            id,
            turn: 0,
            original_bytes: content.len(),
        }
    }

    /// 空关键词不命中任何消息（避免「/find 空参数」把全表当命中）。
    #[test]
    fn empty_needle_finds_nothing() {
        let mut q = VecDeque::new();
        q.push_back(msg(1, MessageRole::User, "hello"));
        assert!(scan(&q, "   ").is_empty());
        assert!(scan(&q, "").is_empty());
    }

    /// ASCII 大小写折叠：查询小写命中大写原文，偏移仍指向原文。
    #[test]
    fn scan_folds_ascii_case() {
        let mut q = VecDeque::new();
        q.push_back(msg(7, MessageRole::Agent, "Build FAILED on arm64"));
        let hits = scan(&q, "failed");
        assert_eq!(1, hits.len());
        assert_eq!(7, hits[0].id);
        assert_eq!(1, hits[0].matches);
        assert!(hits[0].snippet.contains("FAILED"), "{}", hits[0].snippet);
    }

    /// 同一消息多处命中记数，但只产出一条命中（游标按消息而非按出现推进）。
    #[test]
    fn one_hit_per_message_counts_occurrences() {
        let mut q = VecDeque::new();
        q.push_back(msg(1, MessageRole::User, "retry retry RETRY"));
        let hits = scan(&q, "retry");
        assert_eq!(1, hits.len());
        assert_eq!(3, hits[0].matches);
    }

    /// 命中顺序与消息表一致，不因命中位置或长度重排。
    #[test]
    fn hits_keep_message_order() {
        let mut q = VecDeque::new();
        q.push_back(msg(1, MessageRole::User, "alpha"));
        q.push_back(msg(2, MessageRole::Agent, "beta alpha"));
        q.push_back(msg(3, MessageRole::System, "gamma"));
        q.push_back(msg(4, MessageRole::ToolResult, "delta alpha"));
        let ids: Vec<u64> = scan(&q, "alpha").iter().map(|h| h.id).collect();
        assert_eq!(vec![1, 2, 4], ids);
    }

    /// 摘要压平换行、保留上下文，首尾溢出补省略号。
    #[test]
    fn snippet_flattens_control_chars_and_marks_overflow() {
        let text = format!("{}\nnext line has needle here\n{}", "x".repeat(40), "y".repeat(80));
        let hits = {
            let mut q = VecDeque::new();
            q.push_back(msg(1, MessageRole::Agent, &text));
            scan(&q, "needle")
        };
        let s = &hits[0].snippet;
        assert!(s.contains("next line has needle here"), "{s}");
        assert!(!s.contains('\n'), "摘要必须单行: {s:?}");
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
    }

    /// CJK 关键词按精确子串命中（无大小写折叠，偏移按字符边界取上下文）。
    #[test]
    fn scan_matches_cjk_substring() {
        let mut q = VecDeque::new();
        q.push_back(msg(1, MessageRole::User, "记忆遗忘在重启后失效，需要复核"));
        let hits = scan(&q, "重启后失效");
        assert_eq!(1, hits.len());
        assert!(hits[0].snippet.contains("重启后失效"), "{}", hits[0].snippet);
    }

    fn make_app() -> (App, crate::test_env::Home) {
        let home = crate::test_env::Home::new("search");
        let gw = crate::client::GatewayClient::new("http://127.0.0.1:1").expect("gateway client");
        (App::new("agents/main.agent.yaml", gw), home)
    }

    /// `/find` 打开首个命中，`n` 前进、`p` 后退，游标循环。
    #[test]
    fn cmd_find_opens_first_hit_and_cycles() {
        let (mut app, _h) = make_app();
        app.add_message(MessageRole::User, "部署失败一次".to_string());
        app.add_message(MessageRole::Agent, "其余正常".to_string());
        app.add_message(MessageRole::System, "再次部署失败".to_string());

        app.cmd_find("部署失败");
        assert_eq!(ActivePanel::Focus, app.active_panel);
        assert_eq!(2, app.search_hits.len());
        assert_eq!(0, app.search_at);
        assert!(app.focus_msg.as_ref().is_some_and(|m| m.content.contains("部署失败一次")));

        // 无参 `/find` 前进一处（同一关键词不重扫）
        app.cmd_find("");
        assert_eq!(1, app.search_at);
        assert!(app.focus_msg.as_ref().is_some_and(|m| m.content.contains("再次部署失败")));

        app.find_step(true);
        assert_eq!(0, app.search_at, "游标应循环回首个命中");
        app.find_step(false);
        assert_eq!(1, app.search_at, "后退一步回到末个命中");
    }

    /// 未找到时不切面板、不残留上次命中（避免跳到旧结果）。
    #[test]
    fn cmd_find_without_match_keeps_chat() {
        let (mut app, _h) = make_app();
        app.add_message(MessageRole::User, "hello".to_string());
        app.cmd_find("不存在的词");
        assert_eq!(ActivePanel::Chat, app.active_panel);
        assert!(app.search_hits.is_empty());
        assert!(app.focus_msg.is_none());
    }
}
