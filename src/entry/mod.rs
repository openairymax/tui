// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// AgentRT TUI - Main entry point
//
// Terminal-based user interface for AgentRT.
// Communicates with the gateway through the event pipe (airy_cli) for all
// runtime operations and observation reads.
//
// 职责边界（0.1.18 拆分）：本文件只管启动编排（日志/主题/参数/网关连接、
// F8 exec 切 CLI）与主循环骨架（渲染节拍、鼠标捕获执行点、事件分派）；
// 键位分派在 keys，终端生命周期（日志初始化/panic 钩子/RAII 守卫）在 term。
//
// Logging:
//   TUI 使用全屏渲染，stderr 日志会直接污染画面（alt screen 共用终端）。
//   因此详细日志写入文件（$AIRY_HOME/logs/agentrt-tui.log，可 RUST_LOG 调级）；
//   用户可见的关键错误在 TUI 启动前/退出后用 eprintln 直接输出。
//     RUST_LOG=debug agentrt-tui          # verbose（写入日志文件）
//     AGENTRT_TUI_LOG=/tmp/tui.log agentrt-tui  # 自定义日志路径

mod mainloop;
mod mouse;
mod start;

pub use start::run;

#[cfg(test)]
mod tests {
    use super::start::cli_command;

    #[test]
    fn cli_switch_always_passes_legacy_tui() {
        let cmd = cli_command("airy_cli");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_os_string()).collect();
        assert_eq!(
            args,
            vec![std::ffi::OsString::from("--legacy-tui")],
            "F8 切 CLI 必须带 --legacy-tui，否则会重新进入 TUI"
        );
    }
}
