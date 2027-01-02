// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use std::path::PathBuf;

use super::model::*;
use super::text::{split_kv, unquote};

pub fn model_yaml_path() -> PathBuf {
    crate::paths::airy_home_path(&["config", "model.yaml"])
}

/// 读取并解析 model.yaml（文件缺失返回空结构，绝不 panic）。
pub fn read_model_yaml() -> ModelYaml {
    let content = match std::fs::read_to_string(model_yaml_path()) {
        Ok(c) => c,
        Err(_) => return ModelYaml::default(),
    };
    parse_model_yaml(&content)
}

/// 行级解析 model.yaml（仅识别 models 表 / default_model / think 段）。
pub(super) fn parse_model_yaml(content: &str) -> ModelYaml {
    let mut out = ModelYaml::default();
    let mut cur_row: Option<ModelRow> = None;
    let mut in_think = false;
    let mut in_slots = false;
    let mut in_models = false;

    for raw in content.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // 顶层键
        if indent == 0 {
            if let Some(rest) = trimmed.strip_prefix("default_model:") {
                out.default_model = unquote(rest.trim()).to_string();
                in_models = false;
                in_think = false;
                continue;
            }
            if trimmed == "models:" {
                in_models = true;
                in_think = false;
                continue;
            }
            if trimmed == "think:" {
                in_think = true;
                in_models = false;
                in_slots = false;
                out.think = Some(ThinkCfg::default());
                continue;
            }
            if trimmed == "slots:" {
                in_slots = true;
                in_models = false;
                in_think = false;
                out.slots = Some(SlotsCfg::default());
                continue;
            }
            in_models = false;
            in_think = false;
            in_slots = false;
            continue;
        }
        // models 表：列表项 `- name:`（2 空格缩进）
        if in_models && indent == 2 {
            if let Some(rest) = trimmed.strip_prefix("- name:") {
                if let Some(prev) = cur_row.take() {
                    out.rows.push(prev);
                }
                cur_row = Some(ModelRow {
                    name: unquote(rest.trim()).to_string(),
                    ..Default::default()
                });
                continue;
            }
        }
        // models 表字段（4 空格缩进）
        if in_models && indent == 4 {
            if let Some(row) = cur_row.as_mut() {
                if let Some((k, v)) = split_kv(trimmed) {
                    set_row_field(row, k, v);
                }
            }
            continue;
        }
        // think 段字段（2 空格缩进）
        if in_think && indent == 2 {
            if let (Some(cfg), Some((k, v))) = (out.think.as_mut(), split_kv(trimmed)) {
                match k {
                    "enabled" => cfg.enabled = Some(v == "true"),
                    "think2_slow_model" => cfg.slow_model = unquote(v).to_string(),
                    "think1_fast_model" => cfg.fast_model = unquote(v).to_string(),
                    "think1_prof_model" => cfg.prof_model = unquote(v).to_string(),
                    "timeout_ms" => cfg.timeout_ms = unquote(v).to_string(),
                    _ => {}
                }
            }
            continue;
        }
        // slots 段字段（2 空格缩进）：t2/t1f/t1p 只引用 models 的 model_id
        if in_slots && indent == 2 {
            if let (Some(cfg), Some((k, v))) = (out.slots.as_mut(), split_kv(trimmed)) {
                match k {
                    "t2" => cfg.t2 = unquote(v).to_string(),
                    "t1f" => cfg.t1f = unquote(v).to_string(),
                    "t1p" => cfg.t1p = unquote(v).to_string(),
                    _ => {}
                }
            }
            continue;
        }
        // 其他缩进内容：保持解析器状态（如 models 内注释/高级配置）由 set_row_field 兜底
        if in_models && indent >= 4 {
            if let Some(row) = cur_row.as_mut() {
                if let Some((k, v)) = split_kv(trimmed) {
                    set_row_field(row, k, v);
                }
            }
        }
    }
    if let Some(prev) = cur_row.take() {
        out.rows.push(prev);
    }
    // slots 优先：槽位非空即覆盖废弃 think.*_model；无 think 段时合成一份
    // 供向导展示（写入仍走 slots，不回写废弃键）。
    if let Some(slots) = out.slots.clone() {
        let t = out.think.get_or_insert_with(ThinkCfg::default);
        if !slots.t2.is_empty() {
            t.slow_model = slots.t2;
        }
        if !slots.t1f.is_empty() {
            t.fast_model = slots.t1f;
        }
        if !slots.t1p.is_empty() {
            t.prof_model = slots.t1p;
        }
    }
    out
}

/// 模型行字段赋值（含高级配置；cost 字段暂不展示由 llm_d 管理）。
fn set_row_field(row: &mut ModelRow, k: &str, v: &str) {
    let v = unquote(v.trim()).trim().to_string();
    match k {
        "name" => row.name = v,
        "mode" => row.mode = v,
        "api_format" => row.api_format = v,
        "base_url" => row.base_url = v,
        "model_id" => row.model_id = v,
        "api_key_env" => row.api_key_env = v,
        "extra_headers" => row.extra_headers = v,
        "context_window" => row.context_window = v,
        "max_output" => row.max_output = v,
        "tool_rounds" => row.tool_rounds = v,
        "vision" => row.vision = v,
        "thinking" => row.thinking = v,
        _ => {}
    }
}

/// 就地更新 model.yaml：patch models 表第 idx 行 + think 段。
///
