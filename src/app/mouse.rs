// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 鼠标语义（0.1.21 IS-16）：命中表 → 应用动作。
//
// 职责边界：本单元只消费渲染期登记的命中表，不反推布局、不持坐标常量，
// 也不接触终端能力（捕获开关与事件读取在 entry，几何算术在 engine::hit）。
// 因此「点哪儿会怎样」可脱终端单测。

use ratatui::layout::Rect;

use super::*;
use crate::engine::hit::{self, Hit, Zone};

impl App {
    /// 左键按下。命中会话 tab 即切换；命中滚动轨道则按行定位，并返回
    /// true 表示「已抓住轨道」——调用方据此把后续拖动事件送入
    /// [`App::mouse_drag`]，轨道外的拖动不会带动对话区（那多半是用户在
    /// 选取文本）。
    pub fn mouse_press(&mut self, x: u16, y: u16) -> bool {
        match self.hits.hit(x, y).cloned() {
            Some(Hit {
                zone: Zone::Tab { n },
                ..
            }) => {
                self.switch_tab(n);
                false
            }
            Some(Hit {
                zone:
                    Zone::Scroll {
                        total,
                        viewport,
                    },
                rect,
            }) => {
                self.scroll_to_row(y, rect, total, viewport);
                true
            }
            Some(Hit {
                zone: Zone::Link { url },
                ..
            }) => {
                self.open_link(&url);
                false
            }
            // 审批决议按钮（IS-35）：与 y/a/n 同源提交，点击即裁决。
            Some(Hit {
                zone: Zone::Approve { decision },
                ..
            }) => {
                self.approve_request(decision.action());
                false
            }
            None => false,
        }
    }

    /// 左键拖动。语义与点击同源：纵向位置直接决定距顶偏移，指针即滑块。
    pub fn mouse_drag(&mut self, y: u16) {
        if let Some(Hit {
            zone:
                Zone::Scroll {
                    total,
                    viewport,
                },
            rect,
        }) = self.hits.scroll().cloned()
        {
            self.scroll_to_row(y, rect, total, viewport);
        }
    }

    /// 轨道定位。`scroll_offset` 的语义是「距底部向上滚的行数」，故取补；
    /// 上界按本帧内容量钳位，避免越界偏移在下一帧被视口反向修正时抖动。
    fn scroll_to_row(&mut self, y: u16, track: Rect, total: usize, viewport: usize) {
        let max = total.saturating_sub(viewport);
        let from_top = hit::offset_at(y, track, total, viewport);
        self.scroll_offset = max.saturating_sub(from_top).min(u16::MAX as usize) as u16;
    }

    /// 打开点中的链接。成功与否都留一条可核对的记录：日志给排障，瞬态
    /// 提示给用户（打开器缺失是常见环境问题，静默失败会让人以为点击没生效）。
    fn open_link(&mut self, url: &str) {
        match crate::engine::openurl::open(url) {
            Ok(()) => {
                self.add_log("INFO", format!("打开链接：{url}"));
                self.toast(format!("已在系统浏览器打开：{url}"));
            }
            Err(e) => {
                self.add_log("WARN", format!("打开链接失败：{url}（{e}）"));
                self.toast(format!("无法打开链接：{e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(tag: &str) -> (crate::test_env::Home, App) {
        let home = crate::test_env::Home::new(tag);
        let gw = crate::client::GatewayClient::new("http://127.0.0.1:1").expect("gateway client");
        (home, App::new("agents/main.agent.yaml", gw))
    }

    /// 右侧 1 列、10 行高的轨道（对话区形态）。
    fn track() -> Rect {
        Rect {
            x: 40,
            y: 2,
            width: 1,
            height: 10,
        }
    }

    /// 点击 tab 切换会话，且不进入拖动态。
    #[test]
    fn press_on_tab_switches_session() {
        let (_h, mut a) = app("mouse-tab");
        a.new_session_tab();
        assert_eq!(a.current_tab_index(), 1);
        a.hits.push(Zone::Tab { n: 1 }, Rect { x: 0, y: 0, width: 12, height: 1 });
        assert!(!a.mouse_press(3, 0), "tab 点击不进入拖动");
        assert_eq!(a.current_tab_index(), 0, "应切回主会话");
    }

    /// 点击轨道首行贴底、末行贴顶（scroll_offset 为距底行数）。
    #[test]
    fn press_on_track_positions_the_view() {
        let (_h, mut a) = app("mouse-track");
        let area = track();
        a.hits.push(Zone::Scroll { total: 100, viewport: 10 }, area);
        assert!(a.mouse_press(40, 2), "轨道命中应抓住拖动");
        assert_eq!(a.scroll_offset, 90, "首行 = 顶部 = 距底 90 行");
        assert!(a.mouse_press(40, 11));
        assert_eq!(a.scroll_offset, 0, "末行 = 贴底");
    }

    /// 拖动沿用同一映射，指针离开轨道横向范围仍按行生效。
    #[test]
    fn drag_follows_the_row_only() {
        let (_h, mut a) = app("mouse-drag");
        a.hits.push(Zone::Scroll { total: 100, viewport: 10 }, track());
        a.mouse_drag(6);
        assert_eq!(a.scroll_offset, 50, "第 5 行 = 一半偏移");
    }

    /// 无命中时点击不改动任何状态（例如点在正文区）。
    #[test]
    fn press_without_hit_is_inert() {
        let (_h, mut a) = app("mouse-miss");
        a.scroll_offset = 7;
        assert!(!a.mouse_press(5, 5));
        assert_eq!(a.scroll_offset, 7, "未命中不得改动滚动位置");
    }

    /// 链接命中走打开路径。这里用被协议白名单拒绝的地址：拒绝分支不
    /// spawn 任何进程，测试因此没有副作用，同时覆盖了「失败要可见」。
    #[test]
    fn press_on_link_reports_a_rejected_target() {
        let (_h, mut a) = app("mouse-link");
        a.hits.push(
            Zone::Link {
                url: "file:///etc/passwd".to_string(),
            },
            Rect {
                x: 3,
                y: 4,
                width: 18,
                height: 1,
            },
        );
        assert!(!a.mouse_press(5, 4), "链接点击不进入拖动态");
        assert_eq!(a.toasts().len(), 1, "失败必须给出可见反馈");
    }

    /// IS-35（X5-11）：点击审批卡上的决议按钮即出队并回显，与 y/a/n 同源。
    /// 决议提交走 `tool.approve`（后台任务），故需运行时上下文。
    #[tokio::test]
    async fn press_on_approve_button_resolves_the_head() {
        let (_h, mut a) = app("mouse-approve");
        a.approvals.push(crate::client::PendingApproval {
            request_id: "r1".to_string(),
            tool: "file_write".to_string(),
            agent_id: String::new(),
            params: "{}".to_string(),
            created_at: Some(1_700_000_000),
        });
        a.hits.push(
            Zone::Approve {
                decision: crate::engine::hit::Decision::Deny,
            },
            Rect {
                x: 10,
                y: 8,
                width: 12,
                height: 1,
            },
        );
        assert!(!a.mouse_press(12, 8), "审批点击不进入拖动态");
        assert!(a.approvals.is_empty(), "决议后应立即出队");
        let note = a.messages.back().expect("决议回显").content.clone();
        assert!(note.contains("已拒绝工具「file_write」"), "{note}");
    }
}
