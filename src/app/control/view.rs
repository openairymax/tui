// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::super::*;

impl App {
    /// 对话滚动（0.1.18 B11/W14 滚动契约）：偏移钳位到可滚总量
    /// `chat_scroll_max`（渲染每帧回写）。内容未超出视口时该值为 0，
    /// 滚动为 no-op——消除"按键无反馈"的脏偏移积累（V11.3）。
    pub fn scroll_up(&mut self) {
        self.scroll_offset = (self.scroll_offset + 1).min(self.chat_scroll_max);
        self.maybe_request_older();
    }

    /// 对话下滚：同上钳位，0 封底（最新消息）。
    pub fn scroll_down(&mut self) {
        self.scroll_offset = self.scroll_offset.saturating_sub(1);
    }

    /// 上翻一页：步长 = `page_step`（= 当前视口高度，渲染每帧回写，
    /// resize 自动跟随——固定常量翻页已废除，V11.2）。
    pub fn scroll_page_up(&mut self) {
        self.scroll_offset = (self.scroll_offset + self.page_step).min(self.chat_scroll_max);
        self.maybe_request_older();
    }

    /// 下翻一页：步长同上。
    pub fn scroll_page_down(&mut self) {
        self.scroll_offset = self.scroll_offset.saturating_sub(self.page_step);
    }

    /// 上半页（X5-09）：步长取当前视口页高的一半，resize 后自动跟随；
    /// 视口极矮时至少 1 行，避免「按了没反应」。
    pub fn scroll_half_up(&mut self) {
        let step = (self.page_step / 2).max(1);
        self.scroll_offset = (self.scroll_offset + step).min(self.chat_scroll_max);
        self.maybe_request_older();
    }

    /// 下半页：步长同上。
    pub fn scroll_half_down(&mut self) {
        let step = (self.page_step / 2).max(1);
        self.scroll_offset = self.scroll_offset.saturating_sub(step);
    }

    /// 统一动作落地（X5-08）：键盘与鼠标解析出同一 `Action` 后只走此处，
    /// 两侧不存在各自的副作用副本。
    pub(crate) fn apply_action(&mut self, action: crate::engine::action::Action) {
        use crate::engine::action::Action;
        match action {
            Action::Allow => self.approve_request("allow"),
            Action::AllowAlways => self.approve_request("always"),
            Action::Deny => self.approve_request("deny"),
            Action::HalfUp => self.scroll_half_up(),
            Action::HalfDown => self.scroll_half_down(),
            Action::MouseToggle => {
                let on = self.toggle_mouse_capture();
                log::info!("Mouse capture: {}", if on { "ON" } else { "OFF" });
            }
            Action::KeymapToggle => self.toggle_keymap(),
            Action::OpenLink => self.open_first_link(),
        }
    }

    /// 打开视口内首个链接（X5-12a）：与鼠标点击同一落地（`engine::url`），
    /// 只取当前可见行里最靠上的一条；无链接时给出提示而非静默。
    pub(crate) fn open_first_link(&mut self) {
        let Some(url) = self.link_rows.first().map(|(_, s)| s.url.clone()) else {
            self.toast("当前视口没有链接");
            return;
        };
        match crate::engine::url::open(&url) {
            Ok(()) => {
                log::info!("Open link: {url}");
                self.toast("已在浏览器打开");
            }
            Err(e) => {
                log::warn!("open link failed: {e}");
                self.toast("无法打开链接");
            }
        }
    }

    /// 键位模式互切（X5-03b）：只改导航绑定偏好，输入与审批语义不变。
    pub(crate) fn toggle_keymap(&mut self) {
        self.keymap = self.keymap.toggle();
        let name = self.keymap.name();
        log::info!("Keymap mode: {name}");
        self.toast(format!("键位模式：{name}"));
    }

    /// 工具卡逐条展开/收起（X5-11a）：Alt+O 的全局展开不受影响，点击只翻
    /// 目标卡；行高缓存按逐条展开态记账，无需整表失效。
    pub(crate) fn toggle_card(&mut self, id: u64) {
        if !self.expanded_cards.remove(&id) {
            self.expanded_cards.insert(id);
        }
    }

    /// 导航意图落地（X5-03a）：模式表只描述意图，副作用只在此处发生。
    pub(crate) fn apply_nav(&mut self, nav: crate::engine::keymap::Nav) {
        use crate::engine::keymap::Nav;
        match nav {
            Nav::LineUp => self.scroll_up(),
            Nav::LineDown => self.scroll_down(),
            Nav::HalfUp => self.scroll_half_up(),
            Nav::HalfDown => self.scroll_half_down(),
            Nav::PageUp => self.scroll_page_up(),
            Nav::PageDown => self.scroll_page_down(),
            Nav::Top => self.scroll_top(),
            Nav::Bottom => self.scroll_bottom(),
        }
    }

    /// 视口滚动到顶（Alt+Home）：偏移 = 可滚总量。
    /// Home 无修饰键语义为输入光标行首（readline 惯例，不在此改写）。
    pub fn scroll_top(&mut self) {
        self.scroll_offset = self.chat_scroll_max;
        self.maybe_request_older();
    }

    /// 视口真正到达顶部时按需续取更早一页（X8-03a）。未渲染出可滚内容
    /// （chat_scroll_max = 0）或仍在底部时不打扰后端；在途与游标尽头由
    /// `request_older_history` 自行挡回。
    fn maybe_request_older(&mut self) {
        if self.chat_scroll_max > 0 && self.scroll_offset >= self.chat_scroll_max {
            self.request_older_history();
        }
    }

    /// 视口滚动到底（Alt+End）：偏移归零（最新消息）。
    pub fn scroll_bottom(&mut self) {
        self.scroll_offset = 0;
    }

    /// 观测对话总量变化并驱动底部跟随浮标（§6.2 #5）。渲染每帧调用：
    /// 仅在脱离底部（scroll_offset > 0）时累计净新增行，回到未脱离态即
    /// 清零；宽度变化视为重排，只重置基线不计数。浮标值按发布节拍
    /// 节流，避免逐帧抖动导致文案不可读。
    pub fn follow_observe(&mut self, total: usize, width: u16) {
        let reflow = width != self.last_width;
        self.last_width = width;
        // 顶部前插更早记录后冻结一次（X8-03a）：这类增长来自旧内容而不是
        // 底部新消息，累加到距底偏移会把读者甩回更旧的一段。
        let freeze = std::mem::take(&mut self.follow_freeze_once);
        if self.scroll_offset > 0 && !reflow && !freeze {
            let grow = total.saturating_sub(self.last_total);
            self.follow_new = self.follow_new.saturating_add(grow);
            // 锚点联动（X5-09b）：上滚阅读时新增行只落在底部，距底偏移
            // 同步增长才能让视口里的文字原地不动；重排（宽度变化）不算
            // 增长，否则一次 resize 会把读者甩到别处。
            self.scroll_offset = self
                .scroll_offset
                .saturating_add(grow.min(u16::MAX as usize) as u16);
        }
        self.last_total = total;
        if self.scroll_offset == 0 {
            self.follow_new = 0;
            self.follow_shown = 0;
            self.follow_at_ms = self.clock_ms;
            return;
        }
        if self.clock_ms.saturating_sub(self.follow_at_ms)
            >= crate::budget::DEFAULT_LIVE_PUBLISH_INTERVAL_MS
        {
            self.follow_at_ms = self.clock_ms;
            self.follow_shown = self.follow_new;
        }
    }

    /// 底部跟随浮标（§6.2 #5）：脱离底部时返回节流后的新增行数，
    /// 未脱离底部返回 None（不呈递浮标）。
    pub fn follow_badge(&self) -> Option<usize> {
        if self.scroll_offset > 0 {
            Some(self.follow_shown)
        } else {
            None
        }
    }

    /// 鼠标滚轮捕获会话级切换（Ctrl+M）：返回切换后的状态，调用方据此
    /// 执行 Enable/DisableMouseCapture 终端序列。默认开（鼠标一等公民），
    /// 关闭后终端原生文本选择回归，键盘路径不受影响。
    pub fn toggle_mouse_capture(&mut self) -> bool {
        self.mouse_capture = !self.mouse_capture;
        self.mouse_capture
    }

    /// 鼠标滚轮一行滚动量：Shift 加速 / Ctrl 细粒度（W14）。
    pub fn wheel_lines(&self, shift: bool, ctrl: bool) -> u16 {
        if ctrl {
            1
        } else if shift {
            self.page_step
        } else {
            3
        }
    }

    /// 鼠标滚轮上滚：普通滚动与翻页共用钳位契约。
    pub fn wheel_up(&mut self, lines: u16) {
        self.scroll_offset = (self.scroll_offset + lines).min(self.chat_scroll_max);
        self.maybe_request_older();
    }

    /// 鼠标滚轮下滚。
    pub fn wheel_down(&mut self, lines: u16) {
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    /// 焦点视图（Alt+F）：快照最近一条回复进入全屏只读视图。无回复时
    /// 提示且不切换。快照与滚动独立于对话区，Esc 退出恢复原视口。
    pub fn focus_open(&mut self) {
        let Some(m) = self
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::Agent)
        else {
            self.add_message(MessageRole::System, "暂无可全屏查看的回复。".to_string());
            return;
        };
        self.focus_msg = Some(m.clone());
        self.focus_scroll = 0;
        self.active_panel = ActivePanel::Focus;
    }

    /// 焦点视图滚动（钳位到 `focus_scroll_max`，渲染每帧回写）。
    pub fn focus_scroll_up(&mut self) {
        self.focus_scroll = (self.focus_scroll + 1).min(self.focus_scroll_max);
    }

    /// 焦点视图下滚。
    pub fn focus_scroll_down(&mut self) {
        self.focus_scroll = self.focus_scroll.saturating_sub(1);
    }

    /// 焦点视图上翻一页（步长 = 视口高度 SSoT）。
    pub fn focus_page_up(&mut self) {
        let step = self.page_step as usize;
        self.focus_scroll = (self.focus_scroll + step).min(self.focus_scroll_max);
    }

    /// 焦点视图下翻一页。
    pub fn focus_page_down(&mut self) {
        self.focus_scroll = self.focus_scroll.saturating_sub(self.page_step as usize);
    }

    /// 全量会话视图（X8-04a）：Ctrl+O 切换。每次打开都回到最新（底部），
    /// 关闭后对话区视口原样保留——两条滚动路径互不写对方的偏移。
    pub fn toggle_transcript(&mut self) {
        self.transcript_open = !self.transcript_open;
        if self.transcript_open {
            self.transcript_scroll = 0;
        }
    }

    /// 关闭全量会话视图（Esc / Ctrl+O 再按）；检索随之收束。
    pub fn close_transcript(&mut self) {
        self.transcript_open = false;
        self.search.close();
    }

    /// 全量会话视图上滚一行（钳位到 `transcript_scroll_max`，渲染每帧回写）。
    pub fn transcript_scroll_up(&mut self) {
        self.transcript_scroll = (self.transcript_scroll + 1).min(self.transcript_scroll_max);
    }

    /// 全量会话视图下滚一行，0 封底（最新）。
    pub fn transcript_scroll_down(&mut self) {
        self.transcript_scroll = self.transcript_scroll.saturating_sub(1);
    }

    /// 全量会话视图上翻一页（步长 = 视口高度 SSoT）。
    pub fn transcript_page_up(&mut self) {
        self.transcript_scroll =
            (self.transcript_scroll + self.page_step).min(self.transcript_scroll_max);
    }

    /// 全量会话视图下翻一页。
    pub fn transcript_page_down(&mut self) {
        self.transcript_scroll = self.transcript_scroll.saturating_sub(self.page_step);
    }

    /// 全量会话视图直达最旧一条。
    pub fn transcript_top(&mut self) {
        self.transcript_scroll = self.transcript_scroll_max;
    }

    /// 全量会话视图直达最新一条。
    pub fn transcript_bottom(&mut self) {
        self.transcript_scroll = 0;
    }

    /// 全量会话视图按行滚动（滚轮步长由控制面给出：默认 3 行、Ctrl 1 行、
    /// Shift 一页），与键盘滚动共用同一钳位。
    pub fn transcript_wheel(&mut self, up: bool, lines: u16) {
        self.transcript_scroll = if up {
            self.transcript_scroll
                .saturating_add(lines)
                .min(self.transcript_scroll_max)
        } else {
            self.transcript_scroll.saturating_sub(lines)
        };
    }

    /// 打开全文检索（X8-04b）：只在全文会话视图内可用，打开即清空上次查询。
    pub fn open_search(&mut self) {
        if self.transcript_open {
            self.search.open();
        }
    }

    /// 关闭检索框（全文会话视图保持不动）。
    pub fn close_search(&mut self) {
        self.search.close();
    }

    /// 查询串追加一个字符并立即跳向首个命中。
    pub fn search_push(&mut self, c: char) {
        self.search.push(c);
        self.search_jump();
    }

    /// 查询串退格并跟随新的首个命中。
    pub fn search_pop(&mut self) {
        self.search.pop();
        self.search_jump();
    }

    /// 跳到下一条命中并滚到该行（循环）。
    pub fn search_next(&mut self) {
        self.search.next();
        self.search_jump();
    }

    /// 跳到上一条命中并滚到该行（循环）。
    pub fn search_prev(&mut self) {
        self.search.prev();
        self.search_jump();
    }

    /// 把当前命中行滚到视口顶端：命中行号自顶计数，距底偏移与之互补。
    /// `transcript_scroll_max` 由渲染每帧回写，超出即钳位到底。
    pub fn search_jump(&mut self) {
        if let Some(line) = self.search.anchor() {
            let line = line.min(self.transcript_scroll_max as u32) as u16;
            self.transcript_scroll = self.transcript_scroll_max.saturating_sub(line);
        }
    }

    /// F3 日志面板：向更早方向滚一条（距最新的条目偏移 +1）。
    pub fn logs_scroll_older(&mut self) {
        self.logs_scroll = self.logs_scroll.saturating_add(1);
    }

    /// F3 日志面板：向最新方向滚一条（偏移减 1，0 封底）。
    pub fn logs_scroll_newer(&mut self) {
        self.logs_scroll = self.logs_scroll.saturating_sub(1);
    }

    /// 思考链视图：向更早方向滚一行（正文首行下标 +1，顶部为上界由渲染钳位）。
    pub fn think_scroll_up(&mut self) {
        self.think_scroll = self.think_scroll.saturating_add(1);
    }

    /// 思考链视图：向更新方向滚一行（下标减 1，0 封底）。
    pub fn think_scroll_down(&mut self) {
        self.think_scroll = self.think_scroll.saturating_sub(1);
    }

    /// 思考链视图：上翻一页（与 chat 的 PgUp 步长一致，10 行）。
    pub fn think_page_up(&mut self) {
        self.think_scroll = self.think_scroll.saturating_add(10);
    }

    /// 思考链视图：下翻一页。
    pub fn think_page_down(&mut self) {
        self.think_scroll = self.think_scroll.saturating_sub(10);
    }

    /// Ctrl+C 退出确认（0.1.19 L7 U2）：首次按下只提示，窗口内二次按下
    /// 才返回 true；空闲态与 busy 态共用本入口。`now` 由调用方注入，
    /// 便于窗口边界的确定性单测。
    pub fn confirm_exit(&mut self, now: Instant) -> bool {
        if self.exit_guard.confirm(now) {
            return true;
        }
        self.add_message(MessageRole::System, "再按一次 Ctrl+C 退出".to_string());
        false
    }

    /// Shutdown gracefully.
    pub async fn shutdown(&mut self) -> Result<()> {
        self.persist_tabs();
        if self.connected {
            self.add_message(MessageRole::System, "Shutting down...".to_string());
        }
        // 指标生产出口：退出前把实验开关/门禁计数落到日志，便于事后审计。
        crate::feature::metrics::dump();
        Ok(())
    }

    /// D-11：token 计数的界面唯一出口。usage.total 直接显示，不做换算；
    /// 有任一来源为估算值时加 `~` 前缀，避免把估算当成精确账。
    pub fn tok_text(&self) -> String {
        if self.tokens_est {
            format!("~{}", self.tokens)
        } else {
            self.tokens.to_string()
        }
    }

    /// 单轮 token 入账（D-11）：优先 usage.total（provider 同源）；旧引擎
    /// 无 usage 时回退 tokens_used（use_ticks），估算来源做粘滞标记。
    pub fn acc_tokens(&mut self, r: &crate::client::RunResponse) {
        match r.usage.as_ref() {
            Some(u) => {
                self.tokens += u.total;
                self.tokens_est |= u.estimated();
            }
            None => {
                if let Some(t) = r.tokens_used {
                    self.tokens += t;
                }
            }
        }
    }

    /// Get elapsed time as formatted string.
    pub fn elapsed_time(&self) -> String {
        let elapsed = self.session_start.elapsed();
        let seconds = elapsed.as_secs();
        let hours = seconds / 3600;
        let minutes = (seconds % 3600) / 60;
        let secs = seconds % 60;

        if hours > 0 {
            format!("{}h{:02}m{:02}s", hours, minutes, secs)
        } else {
            format!("{:02}m{:02}s", minutes, secs)
        }
    }
}
