// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 输入编辑：光标移动与增删改、历史回溯、Tab 补全、IME 拼音候选联动。

use super::*;
use crate::budget::MAX_PASTE_FOLD_BYTES;

impl App {
    /// 记录一条输入历史（去重：与最近一条相同则跳过；容量 50）。
    pub(super) fn push_history(&mut self, input: &str) {
        let t = input.trim();
        if t.is_empty() {
            return;
        }
        if self.input_history.last().map(|s| s.as_str()) == Some(t) {
            return;
        }
        self.input_history.push(t.to_string());
        if self.input_history.len() > 50 {
            self.input_history.remove(0);
        }
        // 新提交后回到手输状态
        self.history_pos = None;
    }

    /// 浏览上一条输入历史（Alt+↑；历史空时无操作）。
    pub fn history_prev(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            Some(p) => p.saturating_sub(1),
            None => self.input_history.len() - 1,
        };
        self.history_pos = Some(next);
        self.input = self.input_history[next].clone();
        self.paste_folds.clear();
        // 历史回填后光标置于末尾（readline 惯例）
        self.cursor = self.input.len();
    }

    /// 浏览下一条输入历史（Alt+↓；越界回到手输状态并清空输入）。
    pub fn history_next(&mut self) {
        let Some(p) = self.history_pos else {
            return;
        };
        if p + 1 < self.input_history.len() {
            self.history_pos = Some(p + 1);
            self.input = self.input_history[p + 1].clone();
        } else {
            // 已到最后一条 → 回到手输状态
            self.history_pos = None;
            self.input.clear();
        }
        self.paste_folds.clear();
        // 历史回填后光标置于末尾（readline 惯例）
        self.cursor = self.input.len();
    }
}

mod ime;

impl App {
    // ─────────── 输入编辑（光标感知，readline 风格） ───────────

    /// 在光标处插入一个字符。
    pub fn input_insert_char(&mut self, c: char) {
        let pos = self.cursor.min(self.input.len());
        if !self.input.is_char_boundary(pos) {
            return;
        }
        self.input.insert(pos, c);
        self.cursor = pos + c.len_utf8();
    }

    /// 在光标处插入多字节文本（Alt+Enter 换行用）。
    pub fn input_insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let pos = self.cursor.min(self.input.len());
        if !self.input.is_char_boundary(pos) {
            return;
        }
        self.input.insert_str(pos, text);
        self.cursor = pos + text.len();
    }

    /// 粘贴落点（0.1.19 L7 U3，TUI 方案 §6.4 #2/#3）。
    ///
    /// 阈值内直接插入（多行即多行编辑）；超阈值只插入占位并把原文收进
    /// 折叠台账——输入缓冲不被大块文本撑爆，逐帧渲染成本恒定。
    pub fn input_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if text.len() <= MAX_PASTE_FOLD_BYTES {
            self.input_insert_text(text);
            return;
        }
        let slot = paste_slot(text);
        self.input_insert_text(&slot);
        self.add_log(
            "INFO",
            format!("大粘贴已折叠：{}（{} 字节）", slot, text.len()),
        );
        self.toast(slot.clone());
        self.paste_folds.push(PasteFold {
            slot,
            body: text.to_string(),
        });
    }

    /// 取走输入并展开折叠占位（提交路径唯一入口）。
    ///
    /// 单遍扫描输入：命中占位即替换为原文，已展开的原文不再参与匹配，
    /// 因此正文里出现同样的占位字样也不会被二次展开。占位被用户删改的
    /// 折叠条目随之丢弃——输入框所见即所发。
    pub fn take_input(&mut self) -> String {
        let input = std::mem::take(&mut self.input);
        self.cursor = 0;
        if self.paste_folds.is_empty() {
            return input;
        }
        let mut folds = std::mem::take(&mut self.paste_folds);
        let mut out = String::with_capacity(input.len());
        let mut rest = input.as_str();
        while !rest.is_empty() {
            // 命中即消费：同形占位按出现顺序各展开一次，多出的字样保持原样。
            match folds.iter().position(|f| rest.starts_with(&f.slot)) {
                Some(i) => {
                    let fold = folds.remove(i);
                    out.push_str(&fold.body);
                    rest = &rest[fold.slot.len()..];
                }
                None => {
                    let Some(c) = rest.chars().next() else {
                        break;
                    };
                    out.push(c);
                    rest = &rest[c.len_utf8()..];
                }
            }
        }
        out
    }

    /// Backspace：删除光标前一个字符。
    pub fn input_backspace(&mut self) {
        if self.cursor == 0 || self.input.is_empty() {
            self.cursor = 0;
            return;
        }
        let pos = self.cursor.min(self.input.len());
        if !self.input.is_char_boundary(pos) {
            return;
        }
        // 回退一个字符边界
        let start = match self.input[..pos].char_indices().next_back() {
            Some((i, _)) => i,
            None => return,
        };
        self.input.drain(start..pos);
        self.cursor = start;
    }

    /// Delete：删除光标后一个字符。
    pub fn input_delete_after(&mut self) {
        let pos = self.cursor.min(self.input.len());
        if pos >= self.input.len() || !self.input.is_char_boundary(pos) {
            return;
        }
        let end = match self.input[pos..].char_indices().nth(1) {
            Some((i, _)) => pos + i,
            None => self.input.len(),
        };
        self.input.drain(pos..end);
    }

    /// ←：光标左移一个字符。
    pub fn cursor_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let pos = self.cursor.min(self.input.len());
        if !self.input.is_char_boundary(pos) {
            return;
        }
        self.cursor = match self.input[..pos].char_indices().next_back() {
            Some((i, _)) => i,
            None => 0,
        };
    }

    /// →：光标右移一个字符。
    pub fn cursor_right(&mut self) {
        let pos = self.cursor.min(self.input.len());
        if pos >= self.input.len() || !self.input.is_char_boundary(pos) {
            return;
        }
        self.cursor = match self.input[pos..].char_indices().nth(1) {
            Some((i, _)) => pos + i,
            None => self.input.len(),
        };
    }

    /// Home / Ctrl+A：光标到开头。
    pub fn cursor_home(&mut self) {
        self.cursor = 0;
    }

    /// End / Ctrl+E：光标到末尾。
    pub fn cursor_end(&mut self) {
        self.cursor = self.input.len();
    }

    /// Ctrl+W：删除光标前一个词（空白分隔）。
    pub fn input_delete_word_before(&mut self) {
        let pos = self.cursor.min(self.input.len());
        if pos == 0 || !self.input.is_char_boundary(pos) {
            return;
        }
        let before = &self.input[..pos];
        // 先跳过词尾空白，再删到词首（T-18：无 unwrap，空切片自然退出）
        let mut end = before.len();
        while end > 0 {
            let Some(prev) = before[..end].chars().next_back() else {
                break;
            };
            if !prev.is_whitespace() {
                break;
            }
            end -= prev.len_utf8();
        }
        while end > 0 {
            let Some(prev) = before[..end].chars().next_back() else {
                break;
            };
            if prev.is_whitespace() {
                break;
            }
            end -= prev.len_utf8();
        }
        self.input.drain(end..pos);
        self.cursor = end;
    }

    /// Ctrl+U：删除光标前全部内容。
    pub fn input_delete_to_start(&mut self) {
        let pos = self.cursor.min(self.input.len());
        if pos == 0 || !self.input.is_char_boundary(pos) {
            return;
        }
        self.input.drain(..pos);
        self.cursor = 0;
    }

    /// Tab 补全：补全 / 命令或技能名。
    ///
    /// 取光标前的当前词，按前缀匹配候选；再次 Tab 在当前候选间循环
    /// （当前词已等于某候选时取下一个，天然支持循环，无需额外状态）。
    pub fn tab_complete(&mut self) {
        // 候选：/ 命令 + 本地技能名
        let mut cands: Vec<String> = vec![
            "/model".into(),
            "/task".into(),
            "/set-key".into(),
            "/hiairy".into(),
            "/help".into(),
            "/clear".into(),
            "/status".into(),
            "/theme".into(),
            "/sessions".into(),
            "/new".into(),
            "/close".into(),
            "/rename".into(),
            "/memory".into(),
            "/skills".into(),
            "/board".into(),
            "/events".into(),
            "/think".into(),
            "/chain".into(),
            "/daemons".into(),
            "/health".into(),
            "/evolution".into(),
            "/selfhost".into(),
            "/diag".into(),
            "/agents".into(),
            "/tools".into(),
            "/models".into(),
            "/mem".into(),
            "/trace".into(),
            "/dlogs".into(),
            "/rpc".into(),
        ];
        cands.extend(self.skills.list().into_iter().map(|s| s.name));
        if cands.is_empty() {
            return;
        }

        // 光标前的当前词（最后一段空白分隔 token）
        let pos = self.cursor.min(self.input.len());
        if !self.input.is_char_boundary(pos) {
            return;
        }
        let before = &self.input[..pos];
        // 空白字符可能是多字节（如全角空格 U+3000），rfind 返回的是该字符
        // 的起始字节索引，+1 会落在字符内部导致切片 panic；必须按该字符的
        // UTF-8 长度推进到下一个字符边界。
        let word_start = before
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let prefix = before[word_start..].to_string();

        let matches: Vec<&String> = cands.iter().filter(|c| c.starts_with(&prefix)).collect();
        if matches.is_empty() {
            return;
        }
        // 当前词已等于某候选 → 取下一个；否则取第一个匹配
        let next = match matches.iter().position(|c| c.as_str() == prefix) {
            Some(p) => matches[(p + 1) % matches.len()].clone(),
            None => matches[0].clone(),
        };
        self.input.replace_range(word_start..pos, &next);
        self.cursor = word_start + next.len();
    }
}
}

/// 折叠占位文案（§6.4 #3 固定格式：`[已粘贴 N KB · M 行]`）。
///
/// 只对字节数取整（向上）与行数计数，不做任何切片，多字节文本天然安全。
fn paste_slot(text: &str) -> String {
    let kb = text.len().div_ceil(1024);
    let lines = text.lines().count().max(1);
    format!("[已粘贴 {} KB · {} 行]", kb, lines)
}
