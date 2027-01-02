// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


/// 运行轮失败载荷：保留机制层 `reason`（事件帧 `fault.reason`），让人话错误
/// 卡片按稳定码归类，而非按文案关键词猜测（§6.13 #2）。`Display` 只吐人话
/// 正文，保证既有 `e.to_string()` 的日志与任务失败提示不被机器码污染。
#[derive(Debug)]
pub(crate) struct RunFault {
    pub(crate) reason: String,
    pub(crate) text: String,
}

impl std::fmt::Display for RunFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for RunFault {}
