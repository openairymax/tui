// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;
use crate::models_cfg::{ModelRow, ThinkCfg};

#[test]
fn registry_is_consistent() {
    assert_eq!(TOTAL_STEPS, 5);
    assert_eq!(FORM_STEPS.len(), 3);
    for (i, s) in FORM_STEPS.iter().enumerate() {
        assert_eq!(s.id, (i as u8) + 3, "表单步骤序号连续");
        assert_eq!(choice_len(s.id), 0);
        for f in s.fields {
            let owners = FORM_STEPS
                .iter()
                .filter(|st| st.fields.iter().any(|ff| ff.key == f.key))
                .count();
            assert_eq!(owners, 1, "字段标识跨步骤唯一：{:?}", f.key);
            assert!(!f.label.0.is_empty() && !f.label.1.is_empty());
            assert!(!f.hint.0.is_empty() && !f.hint.1.is_empty());
            if let FieldKind::Options { opts, .. } = f.kind {
                assert!(
                    opts.contains(&f.fallback),
                    "默认值必须是候选之一：{:?}",
                    f.key
                );
            }
        }
    }
    assert_eq!(choice_len(1), LANG_CHOICES.len());
    assert_eq!(choice_len(2), START_CHOICES.len());
}

#[test]
fn field_spec_covers_all_keys() {
    // T-18 清单门禁：field_spec 的 expect 依赖此不变量——新增 FieldKey
    // 变体而未注册时，本测试先行失败（而非生产环境 panic）。
    for key in [
        FieldKey::Provider,
        FieldKey::Name,
        FieldKey::Mode,
        FieldKey::ApiFormat,
        FieldKey::BaseUrl,
        FieldKey::ModelId,
        FieldKey::ApiKey,
        FieldKey::CtxWindow,
        FieldKey::MaxOutput,
        FieldKey::ToolRounds,
        FieldKey::Vision,
        FieldKey::Thinking,
        FieldKey::ThinkEnabled,
        FieldKey::SlowModel,
        FieldKey::FastModel,
        FieldKey::ProfModel,
    ] {
        let spec = field_spec(key);
        assert_eq!(spec.key, key, "注册表 key 与查询一致：{:?}", key);
    }
}

#[test]
fn local_mode_hides_api_key() {
    let step = form_step(3).expect("步骤 3");
    assert_eq!(step.visible(false).len(), 7);
    assert_eq!(step.visible(true).len(), 6, "本地模型不展示 API Key");
    assert_eq!(step.field_idx(FieldKey::ApiKey), Some(6));
    assert_eq!(step.field_idx(FieldKey::ModelId), Some(5));
}

#[test]
fn cycle_value_semantics() {
    assert_eq!(cycle_value("", &["a", "b"], true), "a");
    assert_eq!(cycle_value("a", &["a", "b"], true), "b");
    assert_eq!(cycle_value("b", &["a", "b"], false), "a");
    assert_eq!(cycle_value("custom", &["a", "b"], false), "custom");
    assert_eq!(cycle_value("custom", &["a", "b"], true), "a");
}

#[test]
fn seed_prefers_yaml_then_fallback() {
    let m = ModelYaml {
        rows: vec![ModelRow {
            name: "我的模型".into(),
            mode: "api".into(),
            api_format: "anthropic".into(),
            base_url: "https://api.anthropic.com".into(),
            model_id: "claude-haiku-4-5-20251001".into(),
            api_key_env: String::new(),
            extra_headers: String::new(),
            context_window: String::new(),
            max_output: "4k".into(),
            tool_rounds: String::new(),
            vision: "true".into(),
            thinking: String::new(),
        }],
        default_model: "claude-haiku-4-5-20251001".into(),
        think: Some(ThinkCfg {
            enabled: Some(false),
            slow_model: String::new(),
            fast_model: "fast-one".into(),
            prof_model: String::new(),
            timeout_ms: String::new(),
        }),
        slots: None,
    };
    let seed = |key| seed_value(key, &m, "hint-model");
    assert_eq!(seed(FieldKey::Provider), "anthropic");
    assert_eq!(seed(FieldKey::Name), "我的模型");
    assert_eq!(seed(FieldKey::ApiKey), "");
    assert_eq!(seed(FieldKey::CtxWindow), "128k", "空值回落注册表默认");
    assert_eq!(seed(FieldKey::MaxOutput), "4k");
    assert_eq!(seed(FieldKey::ToolRounds), "1000");
    assert_eq!(seed(FieldKey::ThinkEnabled), "false");
    assert_eq!(
        seed(FieldKey::SlowModel),
        "claude-haiku-4-5-20251001",
        "回落 default_model"
    );
    assert_eq!(seed(FieldKey::FastModel), "fast-one");
    assert_eq!(seed(FieldKey::ProfModel), "", "专业模型允许留空");

    let empty = ModelYaml::default();
    assert_eq!(
        seed_value(FieldKey::SlowModel, &empty, "hint-model"),
        "hint-model",
        "无 default_model 时回落步骤 3 模型"
    );
    assert_eq!(seed_value(FieldKey::Mode, &empty, ""), "api");
}
