// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 启动形态失败计数（X8-07/X8-08）：`ui_state.json` 记录连续备用屏进入失败次数。
//
// 本单元是 engine 下的**状态落盘小件**（与 term 同属终端生命周期），不做渲染、
// 不碰 ratatui：L1 的「禁止 IO」约束只约束视图模型层，此处显式例外。
//
// 备用屏进入失败常见于限制型终端、复用会话与 IDE 面板：每次启动都先清屏再
// 回滚，用户看到的是「每次启动都闪一下」。连续失败达阈值后，自动形态不再
// 重试备用屏而直接内联；一次全屏成功即清零，显式 `AIRY_TUI_SCREEN` 始终优先。
//
// 落盘用「临时文件 + rename」：写中途被杀不会留下半截 JSON。读取侧对缺失、
// 不可读、损坏一律按「无记录」处理——启动路径绝不因状态文件失败而失败。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths;

/// 状态文件名（纯布局状态，B-4 合规：不含凭据/会话内容）。
const FILE: &str = "ui_state.json";

/// 连续失败阈值：达到即放弃自动全屏。
pub(crate) const FAIL_LIMIT: u32 = 3;

/// 持久化内容；未知字段忽略、缺字段取默认，便于后续追加而不破旧文件。
#[derive(Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    screen_fails: u32,
}

/// 状态文件路径：`<home>/data/agentrt/tui/ui_state.json`。
///
/// 与 `session_store` / `task_store` 同目录：TUI 的布局状态集中一处，
/// 便于整体备份与清理，也避免与机制侧 `data/agentrt/` 根下的运行时数据混放。
fn path() -> PathBuf {
    paths::airy_home_path(&["data", "agentrt", "tui", FILE])
}

/// 读取状态；任何读取/解析失败都退化为默认值。
fn load() -> State {
    let p = path();
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return State::default();
    };
    match serde_json::from_str(&raw) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("ui_state: {} 解析失败（{e}），按无记录处理", p.display());
            State::default()
        }
    }
}

/// 原子写入：目录按需创建，先写临时文件再替换。
fn save(state: &State) {
    let p = path();
    let Some(dir) = p.parent() else {
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::warn!("ui_state: 建目录 {} 失败（{e}）", dir.display());
        return;
    }
    let Ok(raw) = serde_json::to_vec_pretty(state) else {
        return;
    };
    let tmp = p.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, &raw) {
        log::warn!("ui_state: 写 {} 失败（{e}）", tmp.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &p) {
        log::warn!("ui_state: 替换 {} 失败（{e}）", p.display());
        let _ = std::fs::remove_file(&tmp);
    }
}

/// 当前连续失败次数。
pub(crate) fn fails() -> u32 {
    load().screen_fails
}

/// 记录一次备用屏进入失败，返回累计值（封顶阈值，避免无界增长）。
pub(crate) fn note_fail() -> u32 {
    let mut state = load();
    state.screen_fails = state.screen_fails.saturating_add(1).min(FAIL_LIMIT);
    save(&state);
    state.screen_fails
}

/// 备用屏成功进入：清零（已为零则不写盘，避免每次启动都改文件）。
pub(crate) fn reset() {
    if fails() != 0 {
        save(&State::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::Home;

    /// X8-07b #1：文件缺失时计数为 0，且不因此触发回退。
    #[test]
    fn missing_file_reads_zero() {
        let _h = Home::new("ui-state-missing");
        assert_eq!(fails(), 0);
        assert!(fails() < FAIL_LIMIT);
    }

    /// X8-07a：失败计数跨进程持久——写入后重新读取仍然可见。
    #[test]
    fn fail_count_persists() {
        let h = Home::new("ui-state-persist");
        assert_eq!(note_fail(), 1);
        assert_eq!(note_fail(), 2);
        assert_eq!(fails(), 2, "计数值必须落盘可重读");
        assert!(path().exists(), "状态文件应在 data/agentrt/tui 下生成");
        assert!(
            path().starts_with(h.path()),
            "状态文件必须落在 AIRY_HOME 内，不得写进当前工作目录"
        );
    }

    /// X8-07b #2：损坏文件按无记录处理，不 panic 也不阻断启动。
    #[test]
    fn corrupt_file_is_ignored() {
        let _h = Home::new("ui-state-corrupt");
        let p = path();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"{ not json").unwrap();
        assert_eq!(fails(), 0);
        // 损坏后仍可正常写入并恢复计数能力。
        assert_eq!(note_fail(), 1);
        assert_eq!(fails(), 1);
    }

    /// X8-07a：计数封顶阈值，长期失败不会让状态文件无界增长。
    #[test]
    fn fail_count_is_capped() {
        let _h = Home::new("ui-state-capped");
        for _ in 0..(FAIL_LIMIT + 5) {
            note_fail();
        }
        assert_eq!(fails(), FAIL_LIMIT);
    }

    /// 全屏成功后计数清零，下次启动重新尝试备用屏。
    #[test]
    fn reset_clears_failures() {
        let _h = Home::new("ui-state-reset");
        note_fail();
        note_fail();
        reset();
        assert_eq!(fails(), 0);
    }

    /// 临时文件不得残留：rename 成功后目录里只有正式文件。
    #[test]
    fn no_temp_file_left_behind() {
        let _h = Home::new("ui-state-tmp");
        note_fail();
        let tmp = path().with_extension("json.tmp");
        assert!(!tmp.exists(), "原子写入后不得留下临时文件");
    }
}
