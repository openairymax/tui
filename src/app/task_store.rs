// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 任务态启动恢复（D-13）：状态唯一事实源在服务端（协议 task_state 事件与
// agent.turns 断点台账）。旧版本地 task_state.json 已删除——那是与账本
// 并行的第二事实源，跨进程重启时可能把早已结束的任务误报为阻断态。

use super::*;

impl App {
    /// 启动期恢复探测（D-13）：与首帧并发，异步查询服务端未完成回合，
    /// 不占 busy、不阻塞首绘。
    pub fn probe_restore_task_state(&mut self) {
        if self.restore_rx.is_some() {
            return;
        }
        let gw = self.gateway.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = tx.send(gw.rpc_call("agent.turns", serde_json::json!({})).await);
        });
        self.restore_rx = Some(rx);
    }

    /// 消费启动恢复结果：仅当本会话尚未进入阻断态时采用服务端 paused 回合，
    /// 恢复暂停态并给出三选提示；失败或无暂停回合静默（daemon 未起属正常路径）。
    pub fn poll_restore_task_state(&mut self) {
        let Some(mut rx) = self.restore_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(v)) => self.apply_restore_state(&v),
            Ok(Err(e)) => log::debug!("启动恢复查询失败（服务端未起时静默）: {e}"),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                self.restore_rx = Some(rx);
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {}
        }
    }

    fn apply_restore_state(&mut self, v: &serde_json::Value) {
        if self.task_state != TaskState::Executing {
            return;
        }
        let Some(token) = super::task::paused_token(v) else {
            return;
        };
        if token.is_empty() {
            return;
        }
        self.resume_token = Some(token);
        self.task_state = TaskState::Paused;
        log::info!("启动恢复：服务端存在 paused 回合");
        self.add_message(
            MessageRole::System,
            format!(
                "上次退出时有未完成任务（{}）：输入{}。",
                TaskState::Paused.label(),
                TaskState::choices()
            ),
        );
    }
}
