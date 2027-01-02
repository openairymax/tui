// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use std::path::PathBuf;

/// 模型连接表一行（与 model.yaml v2 字段一一对应；高级配置缺省走 llm_d 默认）。
#[derive(Debug, Clone, Default)]
pub struct ModelRow {
    pub name: String,
    pub mode: String,       // api | local
    pub api_format: String, // chat | messages | local（daemon 精确匹配的枚举）
    pub base_url: String,
    pub model_id: String,
    pub api_key_env: String,
    pub extra_headers: String,
    pub context_window: String,
    pub max_output: String,
    pub tool_rounds: String,
    pub vision: String,
    pub thinking: String,
}

impl ModelRow {
    /// 高级配置是否有显式值（决定 patch 时是否写入该键）。
    pub(super) fn advanced_pairs(&self) -> Vec<(&'static str, &str)> {
        let mut v = Vec::new();
        for (k, val) in [
            ("context_window", &self.context_window),
            ("max_output", &self.max_output),
            ("tool_rounds", &self.tool_rounds),
            ("vision", &self.vision),
            ("thinking", &self.thinking),
            ("extra_headers", &self.extra_headers),
        ] {
            if !val.is_empty() {
                v.push((k, val.as_str()));
            }
        }
        v
    }

    /// 基础字段键值对（始终写入）。
    pub(super) fn base_pairs(&self) -> Vec<(&'static str, &str)> {
        vec![
            ("name", &self.name),
            ("mode", &self.mode),
            ("api_format", &self.api_format),
            ("base_url", &self.base_url),
            ("model_id", &self.model_id),
            ("api_key_env", &self.api_key_env),
        ]
    }
}

/// 双思考系统配置：`slots:` 三角色（t2/t1f/t1p）+ `think:` 开关段。
///
/// C-19 起槽位只引用 `models:` 的 model_id，`think.*_model` 三键废弃
/// （仍可读、写入一律落到 slots）。字段名沿用 slow/fast/prof 以便向导
/// 复用，语义即 t2/t1f/t1p。
#[derive(Debug, Clone, Default)]
pub struct ThinkCfg {
    pub enabled: Option<bool>,
    pub slow_model: String,
    pub fast_model: String,
    pub prof_model: String,
    pub timeout_ms: String,
}

/// model.yaml 解析结果。
#[derive(Debug, Clone, Default)]
pub struct ModelYaml {
    pub rows: Vec<ModelRow>,
    pub default_model: String,
    pub think: Option<ThinkCfg>,
    /// 顶层 `slots:` 原始声明（三值为空 = 回落 default_model）。
    pub slots: Option<SlotsCfg>,
}

/// 顶层 `slots:` 段（角色 → model_id）。
#[derive(Debug, Clone, Default)]
pub struct SlotsCfg {
    pub t2: String,
    pub t1f: String,
    pub t1p: String,
}

/// model.yaml 路径：$AIRY_HOME/config/model.yaml（HOME 回退 ~/.airymaxrt）。
