// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 面板状态：board 与 events 的光标、过滤，面板切换，记忆窗口翻页。

use crate::engine::memory::{MemoryEntry, MemorySnapshot};

use super::*;

impl App {
    /// F6 看板状态过滤：空 = 全部；点按过滤后光标回零、多选集合清空
    /// （过滤切换后旧标记可能落在不可见行，留着会误导「已选」计数）。
    pub fn board_set_filter(&mut self, filter: &str) {
        self.board_filter = filter.to_string();
        self.board_cursor = 0;
        self.board_selected.clear();
    }

    /// F6 看板当前可见条目数（应用过滤后；与面板渲染同序：最新在前）。
    pub fn board_visible_count(&self) -> usize {
        let Some(board) = &self.hall_board else {
            return 0;
        };
        let n = if self.board_filter.is_empty() {
            board.entries.len()
        } else {
            board
                .entries
                .iter()
                .filter(|e| e.state == self.board_filter)
                .count()
        };
        n
    }

    /// F6 看板当前选中条目的 execution_id（无则返回空；与渲染同序）。
    pub fn board_selected_exec(&self) -> String {
        let Some(board) = &self.hall_board else {
            return String::new();
        };
        let mut visible: Vec<&HallBoardEntry> = if self.board_filter.is_empty() {
            board.entries.iter().collect()
        } else {
            board
                .entries
                .iter()
                .filter(|e| e.state == self.board_filter)
                .collect()
        };
        visible.reverse(); // 与面板渲染一致：最新在前
                           // 与渲染同序（board.rs 状态分组稳定排序）：此前仅 reverse 取索引，
                           // 混合状态时高亮行与 Enter 详情错位（2.3.13 F6 看板选中错位）。
        visible.sort_by_key(|e| {
            crate::panels::board::state_rank(if e.state.is_empty() {
                "unknown"
            } else {
                &e.state
            })
        });
        // 选中窗口与渲染窗口同一上限：渲染只物化前 64 条，选中若在全量
        // 上取模，条目超窗后 Enter 打开的是屏外条目（与光标 cap 同步）。
        let cap = visible.len().min(crate::panels::board::MAX_BOARD_ROWS);
        visible
            .into_iter()
            .take(cap)
            .nth(self.board_cursor % cap.max(1))
            .map(|e| e.execution_id.clone())
            .unwrap_or_default()
    }

    /// F6 看板已标记条目的 execution_id（与渲染同序，最多 MAX_BOARD_ROWS 条）。
    /// 多选以 task_id 为键；此处把键映射回可回放的执行实例 id。
    pub fn board_selected_execs(&self) -> Vec<String> {
        let Some(board) = &self.hall_board else {
            return Vec::new();
        };
        let mut visible: Vec<&HallBoardEntry> = if self.board_filter.is_empty() {
            board.entries.iter().collect()
        } else {
            board
                .entries
                .iter()
                .filter(|e| e.state == self.board_filter)
                .collect()
        };
        visible.reverse(); // 与面板渲染一致：最新在前
        visible.sort_by_key(|e| {
            crate::panels::board::state_rank(if e.state.is_empty() {
                "unknown"
            } else {
                &e.state
            })
        });
        visible
            .into_iter()
            .take(crate::panels::board::MAX_BOARD_ROWS)
            .filter(|e| self.board_selected.contains(&(e.task_id as usize)))
            .map(|e| e.execution_id.clone())
            .collect()
    }

    /// F6 看板选中行 → 切回对话并回放该任务决策链（复用 /chain 逻辑）。
    /// 多选非空时批量回放所有已标记条目（按渲染同序），否则回放光标行。
    pub fn board_view_selected(&mut self) {
        let execs = if self.board_selected.is_empty() {
            let one = self.board_selected_exec();
            if one.is_empty() {
                Vec::new()
            } else {
                vec![one]
            }
        } else {
            self.board_selected_execs()
        };
        if execs.is_empty() {
            return;
        }
        self.active_panel = ActivePanel::Chat;
        for exec in execs {
            self.cmd_chain(&format!("/chain {}", exec));
        }
    }

    /// F7 事件流光标下移（循环）。上限与渲染窗口一致（只物化最新 256 条）。
    pub fn events_cursor_down(&mut self) {
        let n = self.events_visible_count();
        if n == 0 {
            self.events_cursor = 0;
            return;
        }
        let cap = n.min(crate::panels::events::MAX_EVENT_ROWS);
        self.events_cursor = (self.events_cursor + 1) % cap;
    }

    /// F7 事件流光标上移（循环）。上限与渲染窗口一致。
    pub fn events_cursor_up(&mut self) {
        let n = self.events_visible_count();
        if n == 0 {
            self.events_cursor = 0;
            return;
        }
        let cap = n.min(crate::panels::events::MAX_EVENT_ROWS);
        self.events_cursor = (self.events_cursor + cap - 1) % cap;
    }

    /// F7 事件流类别过滤：空 = 全部；点按过滤后光标回零。
    pub fn events_set_filter(&mut self, filter: &str) {
        self.events_filter = filter.to_string();
        self.events_cursor = 0;
    }

    /// F7 事件流当前可见条数（应用过滤后）。
    pub fn events_visible_count(&self) -> usize {
        if self.events_filter.is_empty() {
            return self.hall_events.len();
        }
        self.hall_events
            .iter()
            .filter(|e| e.category == self.events_filter)
            .count()
    }

    /// F7 事件流选中行 → 对话区展示完整事件 JSON（方便深读）。
    pub fn events_view_selected(&mut self) {
        let Some(e) = self.events_selected() else {
            return;
        };
        self.active_panel = ActivePanel::Chat;
        let pretty =
            serde_json::to_string_pretty(&e.content).unwrap_or_else(|_| e.content.to_string());
        self.add_message(
            MessageRole::System,
            format!(
                "[{}:{}] 事件详情（task={}）\n{}",
                events_category_cn(&e.category),
                e.gseq,
                e.task_id,
                pretty
            ),
        );
    }

    /// F7 事件流当前选中事件（与面板渲染同序：最新在前）。
    pub fn events_selected(&self) -> Option<HallEvent> {
        let mut visible: Vec<&HallEvent> = if self.events_filter.is_empty() {
            self.hall_events.iter().collect()
        } else {
            self.hall_events
                .iter()
                .filter(|e| e.category == self.events_filter)
                .collect()
        };
        visible.reverse(); // 与面板渲染一致：最新在前
        visible
            .get(self.events_cursor % visible.len().max(1))
            .map(|e| (*e).clone())
    }

    /// Toggle a panel. If already active, go back to Chat.
    pub fn toggle_panel(&mut self, panel: ActivePanel) {
        if self.active_panel == panel {
            self.active_panel = ActivePanel::Chat;
        } else {
            self.active_panel = panel;
            if panel == ActivePanel::Memory {
                // 打开面板时经查询帧重新水合镜像（应答回投，不阻塞渲染）；
                // 记忆唯一权威后端是 mem_d，TUI 仅持同步读缓存。
                self.refresh_mem_mirrors();
                self.memory_view.reset();
            }
            if panel == ActivePanel::Plugins {
                // 技能库与记忆同源（mem.* + kind=skill 分区）：打开面板时
                // 重新水合，反映 CLI 侧或其它会话新沉淀的技能。
                self.refresh_mem_mirrors();
                // 整表滚动随面板重开复位（缺口④：视图态不跨面板驻留）
                self.plugins_scroll = 0;
            }
            if panel == ActivePanel::Logs {
                // 缺口⑦：运行时日志合流 daemon 尾读——打开即拉一轮，
                // 之后由 poll_dlogs 的节拍续拉（与 F9 面板共用同一快照）。
                self.start_dlogs();
            }
        }
    }

    /// 0.1.18 B4：打开思考链独立视图（Alt+E）。
    ///
    /// 思考链默认不上屏、不落长期记忆，本视图是唯一的按需查看入口，故用
    /// "打开"而非 toggle 语义：已在视图中时再按 Alt+E 只把滚动归零（回到
    /// 最新思考链顶部），不会意外退回对话。
    pub fn open_think_panel(&mut self) {
        self.active_panel = ActivePanel::Think;
        self.think_scroll = 0;
    }

    /// PgDn：记忆面板向更早方向翻一页（分组窗口懒加载，0.1.9 W8）。
    pub fn memory_page_down(&mut self) {
        self.memory_view.page_down(self.memory_snapshot().total());
    }

    /// PgUp：记忆面板向更新方向翻回一页。
    pub fn memory_page_up(&mut self) {
        self.memory_view.page_up();
    }

    /// 记忆库头部快照：条数与后端名（每帧读取，不克隆记录）。
    ///
    /// 记忆库的呈现读取收拢于此（0.1.21 X1-26b）：面板只读快照，不直呼
    /// 后端；召回、写入与再水合属编排/写路径，仍在 App 内直接使用后端。
    pub(crate) fn memory_snapshot(&self) -> MemorySnapshot {
        MemorySnapshot::new(self.memory.len(), self.memory.backend_name())
    }

    /// 最近 `take` 条记忆的呈现投影（面板重建时整段取用，最新在前）。
    ///
    /// 思考链只投影「有无」，与面板的「含思考链」标记同口径；正文不进入
    /// 快照，避免推理原文借呈现路径留在内存里。
    pub(crate) fn memory_records(&self, take: usize) -> Vec<MemoryEntry> {
        self.memory
            .recent(take)
            .into_iter()
            .map(|r| {
                let has_reasoning = r
                    .reasoning
                    .as_deref()
                    .map(|x| !x.trim().is_empty())
                    .unwrap_or(false);
                MemoryEntry::new(
                    r.role,
                    r.content,
                    r.timestamp,
                    r.tags,
                    has_reasoning,
                    r.conv.unwrap_or_default(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{ConversationMemory, MirrorMemory};

    /// 以 volatile 记忆库替换默认后端：投影口径与网关后端无关。
    fn app_with(records: &[(&str, &str, &str)]) -> App {
        let _home = crate::test_env::Home::new("memory-snapshot");
        let mut app = App::new("agents/main.agent.yaml");
        let mut mem = MirrorMemory::volatile();
        for (role, text, tags) in records {
            mem.seed(role, text, tags, None);
        }
        app.memory = Box::new(mem);
        app
    }

    #[test]
    fn memory_snapshot_reports_total_and_backend() {
        let app = app_with(&[("user", "问", "chat"), ("assistant", "答", "task")]);
        let snap = app.memory_snapshot();
        assert_eq!(snap.total(), 2);
        assert_eq!(snap.backend(), "volatile");
    }

    #[test]
    fn memory_records_project_newest_first_without_reasoning() {
        let app = app_with(&[
            ("user", "第一问", "chat"),
            ("assistant", "第一答", "task,chat"),
        ]);
        let recs = app.memory_records(2);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].role(), "assistant");
        assert_eq!(recs[0].content(), "第一答");
        assert_eq!(recs[0].tags(), "task,chat");
        assert!(!recs[0].has_reasoning());
        assert_eq!(recs[1].content(), "第一问");
    }

    #[test]
    fn memory_records_respect_take_limit() {
        let app = app_with(&[
            ("user", "a", "chat"),
            ("user", "b", "chat"),
            ("user", "c", "chat"),
        ]);
        let recs = app.memory_records(2);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].content(), "c");
        assert_eq!(recs[1].content(), "b");
    }
}
