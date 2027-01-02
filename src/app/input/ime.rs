// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

impl App {
    // ─────────── 内置拼音输入法（Ctrl+1 切换，纯 Rust 引擎） ───────────

    /// 输入框是否进入两行模式：引擎就绪 && 拼音态。
    /// 2.2.3 重新设计（2026-08-23）：Ctrl+1 激活立即把输入框扩为两行
    /// （第一行输入 + 第二行候选区），即使拼音缓冲为空也有 [中] 模式
    /// 指示——此前仅缓冲非空时占行，激活瞬间无任何视觉反馈，用户
    /// 感知为"Ctrl+1 没反应"。
    pub fn ime_visible(&self) -> bool {
        self.ime_engine.is_some() && self.ime_active
    }

    /// Ctrl+1 切换中/英。切回英文时把拼音原文上屏（保留在输入行）。
    /// 词典缺失（engine None）时无效果。
    pub fn ime_toggle(&mut self) {
        if self.ime_engine.is_none() {
            return;
        }
        self.ime_active = !self.ime_active;
        if !self.ime_active {
            self.ime_commit_raw();
        }
    }

    /// 以当前拼音缓冲刷新候选列表（微信式分页 0.1.3：一次取 27 个，
    /// 3 页 × 9；拼音变化后页码/高亮归零——新上下文从第一页首候选开始）。
    pub(in crate::app) fn ime_refresh(&mut self) {
        if let Some(eng) = &self.ime_engine {
            self.ime_cands = eng.query(&self.ime_buf);
        } else {
            self.ime_cands.clear();
        }
        self.ime_pages = self.ime_cands.len().max(1).div_ceil(9);
        self.ime_page = self.ime_page.min(self.ime_pages.saturating_sub(1));
        self.ime_sel = self.ime_sel.min(8);
    }

    /// 拼音原文上屏（插入输入行光标处），清空拼音缓冲与候选。
    pub fn ime_commit_raw(&mut self) {
        if !self.ime_buf.is_empty() {
            let buf = std::mem::take(&mut self.ime_buf);
            self.input_insert_text(&buf);
        }
        self.ime_buf.clear();
        self.ime_cands.clear();
        self.ime_page = 0;
        self.ime_pages = 1;
        self.ime_sel = 0;
    }

    /// 候选字上屏：清空拼音缓冲并保持拼音模式（连续词组输入不中断）。
    pub(in crate::app) fn ime_commit_cand(&mut self, idx: usize) {
        if let Some(text) = self.ime_cands.get(idx).cloned() {
            self.input_insert_text(&text);
        }
        self.ime_buf.clear();
        self.ime_cands.clear();
        self.ime_page = 0;
        self.ime_pages = 1;
        self.ime_sel = 0;
    }

    /// 当前高亮候选在候选池中的绝对下标（None = 无候选）。
    pub fn ime_sel_index(&self) -> Option<usize> {
        let idx = self.ime_page * 9 + self.ime_sel;
        if idx < self.ime_cands.len() {
            Some(idx)
        } else {
            None
        }
    }

    /// 翻页（微信式：,/. 或 PgUp/PgDn）。越界回绕。
    pub fn ime_page_flip(&mut self, dir: isize) {
        if self.ime_pages <= 1 {
            return;
        }
        let pages = self.ime_pages as isize;
        let mut p = self.ime_page as isize + dir;
        if p < 0 {
            p = pages - 1;
        }
        if p >= pages {
            p = 0;
        }
        self.ime_page = p as usize;
    }

    /// 页内高亮移动（微信式：←/→ 选中候选）。
    pub fn ime_move_sel(&mut self, dir: isize) {
        let start = self.ime_page * 9;
        let page_cnt = self.ime_cands.len().saturating_sub(start).min(9);
        if page_cnt == 0 {
            return;
        }
        let mut s = self.ime_sel as isize + dir;
        if s < 0 {
            s = 0;
        }
        if s >= page_cnt as isize {
            s = page_cnt as isize - 1;
        }
        self.ime_sel = s as usize;
    }

    /// 取消拼音（微信语义：清空缓冲，放弃组合，退出拼音态）。
    pub fn ime_cancel(&mut self) {
        self.ime_buf.clear();
        self.ime_cands.clear();
        self.ime_page = 0;
        self.ime_pages = 1;
        self.ime_sel = 0;
        self.ime_active = false;
    }

    /// 拼音态按键处理（仅 ime_active 时调用）。返回 true = 已消费该键。
    pub fn ime_input_char(&mut self, c: char) -> bool {
        if !self.ime_active || self.ime_engine.is_none() {
            return false;
        }
        match c {
            'a'..='z' => {
                self.ime_buf.push(c);
                self.ime_refresh();
            }
            '1'..='9' => {
                // 数字选字：当前页内第 N 个候选（微信式分页）
                let i = (c as usize) - ('1' as usize);
                let idx = self.ime_page * 9 + i;
                if idx < self.ime_cands.len() {
                    self.ime_commit_cand(idx);
                }
            }
            ' ' => {
                // 空格：上屏高亮候选（微信式，默认高亮第一个）
                if let Some(idx) = self.ime_sel_index() {
                    self.ime_commit_cand(idx);
                } else {
                    // 无候选：空格输出拼音原文
                    self.ime_commit_raw();
                }
            }
            ',' | '.' => {
                // 翻页（微信式：, 上一页 / . 下一页）；单页时标点走正常路径
                if self.ime_pages > 1 {
                    self.ime_page_flip(if c == '.' { 1 } else { -1 });
                } else {
                    self.ime_commit_raw();
                    self.ime_active = false;
                    return false;
                }
            }
            _ => {
                // 标点/数字等：先提交拼音原文并退出拼音模式，按键继续
                // 走正常输入路径（由调用方在返回 false 后处理）
                self.ime_commit_raw();
                self.ime_active = false;
                return false;
            }
        }
        true
    }

    /// 拼音态退格：删拼音（空则退出拼音态）。返回 true = 已消费。
    pub fn ime_backspace(&mut self) -> bool {
        if !self.ime_active {
            return false;
        }
        if !self.ime_buf.is_empty() {
            self.ime_buf.pop();
            self.ime_refresh();
        } else {
            self.ime_active = false;
        }
        true
    }

    /// 拼音态 Enter 提交（微信语义）：有候选时上屏高亮候选，无候选时
    /// 提交拼音原文；随后退出拼音态（由调用方提交整行）。返回 true =
    /// 已有拼音态需要先提交。
    pub fn ime_commit_enter(&mut self) -> bool {
        if !self.ime_active {
            return false;
        }
        if let Some(idx) = self.ime_sel_index() {
            self.ime_commit_cand(idx);
        } else {
            self.ime_commit_raw();
        }
        self.ime_active = false;
        true
    }

}
