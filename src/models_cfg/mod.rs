// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

//! model.yaml（v2 表格形式）读写 — 模型连接表 + 双思考系统段。
//!
//! 单一事实来源：`$AIRY_HOME/config/model.yaml`（llm_d / think_d / gateway_d
//! 共同读取）。本模块提供：
//!   - 读：行级容错解析 `models:` 表（每行一个模型）与 `think:` 段；
//!   - 写：就地 patch `models[idx]` 字段、`think:` 段与顶层 `default_model:`
//!     ——仅替换/补插已知键名所在行，保留注释、自定义键与其余模型行（不整
//!     文件重写，避免丢失用户手写内容与格式）。
//!
//! 供 TUI 向导（wizard 模块）与配置面板（panels/config.rs）共用，保证两处
//! 对 model.yaml 的读写口径一致（Unify Design SSoT）。

mod model;
mod parse;
mod patch;
mod text;

pub use model::{ModelRow, ModelYaml, ThinkCfg};
pub use parse::{model_yaml_path, read_model_yaml};
pub use patch::{patch_model_yaml, set_default_model};
#[cfg(test)]
use parse::parse_model_yaml;
#[cfg(test)]
use patch::{build_minimal_yaml, patch_default_model, patch_lines};

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# AgentRT 大语言模型配置文件
models:
  - name: "DeepSeek"
    mode: "api"
    api_format: "openai"
    base_url: "https://api.deepseek.com"
    model_id: "deepseek-v4-flash"
    api_key_env: "MODEL_1_API_KEY"

  - name: "GLM"
    mode: "api"
    api_format: "openai"
    base_url: "https://open.bigmodel.cn/api/paas/v4"
    model_id: "GLM-4.7-Flash"
    api_key_env: "MODEL_2_API_KEY"

default_model: "deepseek-v4-flash"

slots:
  t2: "deepseek-v4-pro"
  t1f: "deepseek-v4-flash"

think:
  enabled: true
"#;

    #[test]
    fn parse_models_table() {
        let m = parse_model_yaml(SAMPLE);
        assert_eq!(m.rows.len(), 2);
        assert_eq!(m.rows[0].name, "DeepSeek");
        assert_eq!(m.rows[0].base_url, "https://api.deepseek.com");
        assert_eq!(m.rows[1].model_id, "GLM-4.7-Flash");
        assert_eq!(m.default_model, "deepseek-v4-flash");
        let slots = m.slots.expect("slots section");
        assert_eq!(slots.t2, "deepseek-v4-pro");
        assert_eq!(slots.t1f, "deepseek-v4-flash");
        let think = m.think.expect("think section");
        assert_eq!(think.enabled, Some(true));
        assert_eq!(think.slow_model, "deepseek-v4-pro");
    }

    #[test]
    fn parse_legacy_think_models_backward_compatible() {
        let src = "think:\n  enabled: true\n  think2_slow_model: \"m-slow\"\n";
        let m = parse_model_yaml(src);
        assert!(m.slots.is_none());
        assert_eq!(m.think.expect("think").slow_model, "m-slow");
    }

    #[test]
    fn patch_preserves_other_rows_and_comments() {
        let row = ModelRow {
            name: "DeepSeek".into(),
            mode: "api".into(),
            api_format: "openai".into(),
            base_url: "https://api.deepseek.com".into(),
            model_id: "deepseek-flash".into(),
            api_key_env: "MODEL_1_API_KEY".into(),
            extra_headers: String::new(),
            ..Default::default()
        };
        let think = ThinkCfg {
            enabled: Some(false),
            slow_model: "deepseek-flash".into(),
            ..Default::default()
        };
        let patched = patch_lines(SAMPLE, 0, &row, &think);
        assert!(patched.contains("model_id: deepseek-flash"));
        assert!(patched.contains("GLM-4.7-Flash"), "第二行模型必须保留");
        assert!(patched.contains("# AgentRT 大语言模型配置文件"));
        assert!(patched.contains("enabled: false"), "think enabled 应更新");
        assert!(patched.contains("t2: deepseek-flash"), "槽位写入 slots 段");
        assert!(
            !patched.contains("think2_slow_model"),
            "不得再写废弃 think.*_model 键"
        );
        assert!(
            !patched.contains("deepseek-v4-flash\""),
            "旧 model_id 应被替换"
        );
    }

    #[test]
    fn append_when_models_empty() {
        let row = ModelRow {
            name: "Local".into(),
            mode: "local".into(),
            api_format: "openai".into(),
            base_url: "http://localhost:11434/v1".into(),
            model_id: "llama3".into(),
            ..Default::default()
        };
        let think = ThinkCfg {
            enabled: Some(true),
            slow_model: "llama3".into(),
            fast_model: "llama3".into(),
            ..Default::default()
        };
        let out = build_minimal_yaml(&row, &think);
        assert!(out.contains("models:"));
        assert!(out.contains("mode: local"));
        assert!(out.contains("t2: llama3"));
        assert!(out.contains("t1f: llama3"));
    }

    #[test]
    fn set_default_model_replaces_and_preserves() {
        let patched = patch_default_model(SAMPLE, "GLM-4.7-Flash");
        assert!(patched.contains("default_model: GLM-4.7-Flash"));
        assert!(
            !patched.contains("default_model: \"deepseek-v4-flash\""),
            "旧默认模型应被替换"
        );
        assert!(
            patched.contains("model_id: \"deepseek-v4-flash\""),
            "模型行本身不动"
        );
        assert!(
            patched.contains("# AgentRT 大语言模型配置文件"),
            "文件头注释保留"
        );
        assert!(patched.contains("t1f: \"deepseek-v4-flash\""), "slots 段保留");
        assert!(patched.contains("name: \"GLM\""), "其余模型行保留");
    }

    #[test]
    fn set_default_model_inserts_when_absent() {
        let src = "# header\nmodels:\n  - name: A\n    model_id: a\n\nthink:\n  enabled: true\n";
        let patched = patch_default_model(src, "a");
        let lines: Vec<&str> = patched.lines().collect();
        let dm = lines
            .iter()
            .position(|l| *l == "default_model: a")
            .expect("插入 default_model");
        let th = lines.iter().position(|l| *l == "think:").expect("think 段");
        assert!(dm < th, "应插入到 think 段之前");
    }

    #[test]
    fn set_default_model_creates_minimal_file() {
        let patched = patch_default_model("", "gpt-4o");
        assert!(patched.contains("default_model: gpt-4o"));
        assert!(patched.ends_with('\n'));
    }
}
