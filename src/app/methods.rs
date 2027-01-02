// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::*;

impl App {

    /// 记录一条运行时日志（F3 面板展示，不依赖网关 HTTP 端点）。
    pub fn add_log(&mut self, level: &str, message: String) {
        if self.logs.len() >= MAX_LOG_ENTRIES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            level: level.to_string(),
            message,
            daemon: None,
        });
    }

    /// Add a chat message.
    pub fn add_message(&mut self, role: MessageRole, content: String) {
        // 时间戳：HH:MM:SS（消息气泡头部展示）
        let timestamp = chrono::Local::now().format("%H:%M:%S").to_string();
        self.add_message_at(role, content, &timestamp);
    }

    /// 按给定时间戳落一条消息（会话恢复复用历史时刻，不伪造当前时间）。
    /// `stamp` 可为 HH:MM:SS 或 RFC3339；无法解析时原样保留，空则记「—」。
    /// 归属当前回合（见 [`App::insert_message`] 的排序约束）。
    fn add_message_at(&mut self, role: MessageRole, content: String, stamp: &str) {
        let turn = self.turn;
        self.insert_message(role, content, stamp, turn);
    }

    /// 按回合归属落屏（IS-24）：消息插入到「最后一个 `turn` 不大于本消息
    /// 回合」的位置，表恒按 (turn, id) 有序。带外到达的回复（回合结算、
    /// 历史回放）因此回到自己的回合行区间，不会挂到后一回合的消息下。
    pub(in crate::app) fn insert_message(&mut self, role: MessageRole, content: String, stamp: &str, turn: u64) {
        let timestamp = if stamp.is_empty() {
            "—".to_string()
        } else if stamp.len() == 8 && stamp.as_bytes().get(2) == Some(&b':') {
            stamp.to_string()
        } else {
            chrono::DateTime::parse_from_rfc3339(stamp)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|_| stamp.to_string())
        };
        self.msg_seq += 1;
        // 终端控制序列净化（0.1.19 §5.5 #8）：所有消息最终都经本入口落屏，
        // 在此统一剥离 OSC/CSI 等序列，避免模型输出或粘贴内容注入终端。
        let content = crate::engine::sanitize::strip(&content);
        // 单 cell 预算（0.1.19 §6.10 #6）：超 64KiB 头尾各半折叠，渲染树
        // 不随单条内容无界增长；原始字节数照实记账（§5.3 originalBytes）。
        let original_bytes = content.len();
        let content = match crate::engine::fold::cap(&content, MAX_TOOL_TEXT_BYTES) {
            Some(capped) => capped,
            None => content,
        };
        let msg = ChatMessage {
            role,
            content,
            timestamp,
            id: self.msg_seq,
            turn,
            original_bytes,
        };

        if self.messages.len() >= MAX_CHAT_MESSAGES {
            self.messages.pop_front();
        }
        // 有序插入：跳过所有不晚于本回合的消息（同回合内 id 已单调）。
        let at = self
            .messages
            .iter()
            .position(|m| m.turn > turn)
            .unwrap_or(self.messages.len());
        self.messages.insert(at, msg);
        // 新消息不强制回底（P2-B）：用户正在向上滚动阅读时不打断视线。
        // scroll_offset 语义为「距底部向上滚的行数」，0 = 最新位置；
        // 用户在底部（0）时无需改动——lines 增长使 max_offset 增加，
        // from_top 自然跟随，视口保持跟随最新；滚离底部（>0）时保持原位。
    }

    /// 记一次异步落地（0.1.18 A 轨 §5A.3 W4）：按**数据来源**记档，档位即 L4
    /// 调度器里的渲染优先级（输入回显 > 流式输出 > 面板刷新 > 后台轮询）。
    /// 同一批内多来源落地时保留最高优先级档位——一帧渲染读的是最新状态。
    pub(crate) fn mark_landed(&mut self, lane: Lane) {
        self.landed = Some(match self.landed {
            Some(prev) => prev.min(lane),
            None => lane,
        });
    }

    /// 取走异步数据落地档位（读后清零）：主循环据此把对应优先级档位入调度队列
    /// （0.1.18 A 轨 §5A.3 W4，L4 调度器的成帧输入之一）。无落地返回 `None`。
    pub fn take_landed(&mut self) -> Option<Lane> {
        self.landed.take()
    }

    /// 入队一条瞬态提示（0.1.19 L7 U7，TUI 方案 §6.3 #4）。
    ///
    /// 时刻在此取一次，队列本身不读时钟；主循环下一轮 `toast_expire`
    /// 负责到期清退并补帧。
    pub(crate) fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(text, Instant::now());
    }

    /// 清退到期提示（时刻由主循环注入）；有变化返回真，调用方补一帧。
    pub(crate) fn toast_expire(&mut self, now: Instant) -> bool {
        self.toasts.expire(now)
    }

    /// 距最近一条提示到期还剩多久（主循环据此收窄事件等待）。
    pub(crate) fn toast_wait(&self, now: Instant) -> Option<Duration> {
        self.toasts.wait(now)
    }

    /// 活跃提示只读视图（渲染层消费）。
    pub(crate) fn toasts(&self) -> &ToastQueue {
        &self.toasts
    }

    /// 进入 leader 待续态（TUI 方案 §5.4 #3：前缀键只登记时刻）。
    pub(crate) fn leader_press(&mut self) {
        self.leader.press(Instant::now());
    }

    /// 是否处于 leader 待续态。
    pub(crate) fn leader_pending(&self) -> bool {
        self.leader.pending()
    }

    /// 放弃 leader 序列（超时外的任意取消键）。
    pub(crate) fn leader_cancel(&mut self) {
        self.leader.cancel();
    }

    /// 到期浮出提示（时刻由主循环注入）；返回真表示需要补一帧。
    pub(crate) fn leader_hint_due(&mut self, now: Instant) -> bool {
        self.leader.hint_due(now)
    }

    /// 提示浮层当前是否可见（渲染层消费）。
    pub(crate) fn leader_hint(&self) -> bool {
        self.leader.hint_visible()
    }

    /// 距提示浮出还剩多久（主循环据此收窄事件等待）。
    pub(crate) fn leader_wait(&self, now: Instant) -> Option<Duration> {
        self.leader.wait(now)
    }

    /// 最近一个完整围栏代码块的原文（TUI 方案 §6.3 #5）。
    ///
    /// 逆序扫描对话消息，流式中的尾部文本作为兜底；未闭合围栏与空块不计。
    pub(crate) fn last_code(&self) -> Option<String> {
        for msg in self.messages.iter().rev() {
            if let Some(code) = crate::markdown::last_fenced(&msg.content) {
                return Some(code);
            }
        }
        crate::markdown::last_fenced(&self.streaming_text)
    }
}

