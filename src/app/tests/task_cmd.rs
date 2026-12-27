// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 显式 /task 命令解析：与普通聊天/相似前缀命令区分，目标保真。

use super::*;

#[test]
fn task_cmd_parses_goal_case_insensitive() {
    let r = crate::app::task::parse_task_cmd("/TASK  读取配置并汇总  ").unwrap();
    assert_eq!(r.unwrap(), "读取配置并汇总");
}

#[test]
fn task_cmd_usage_on_empty_goal() {
    assert_eq!(
        crate::app::task::parse_task_cmd("/task").unwrap().unwrap_err(),
        crate::app::task::TASK_USAGE
    );
    assert_eq!(
        crate::app::task::parse_task_cmd("/task   ").unwrap().unwrap_err(),
        crate::app::task::TASK_USAGE
    );
}

#[test]
fn task_cmd_ignores_other_commands_and_cjk_prefix() {
    assert!(crate::app::task::parse_task_cmd("/tasks").is_none());
    assert!(crate::app::task::parse_task_cmd("/tasker x").is_none());
    assert!(crate::app::task::parse_task_cmd("/model x").is_none());
    assert!(crate::app::task::parse_task_cmd("你好").is_none());
}
