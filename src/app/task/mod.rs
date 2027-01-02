// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 任务提交与状态机：输入分发、阻断态三选、终态落盘。
// （普通对话回合与结果应用已拆至 chat.rs，见 O-106。）

mod state;
mod submit;

pub(super) use state::paused_token;
#[cfg(test)]
pub(super) use submit::{parse_task_cmd, TASK_USAGE};
