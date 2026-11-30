// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

//! 本地推理端点目录（与 agentrt/commons/include/airy_defaults.h 同值）。
//!
//! 三处「本地」语义不同，禁止互相顶替：providers 适配器缺省 vLLM /
//! OpenAI 兼容口 8080；platform_gpu 探测平台加速服务口 8000；自托管
//! llama-server 用 11435，Ollama 保留 11434。CI 值一致性门禁逐项比对
//! 两侧字面量，本文件是 TUI 侧唯一权威源。

#![allow(dead_code)]

/// providers 适配器缺省口（vLLM / OpenAI 兼容）
pub(crate) const PROVIDERS_PORT: u16 = 8080;
/// 平台加速服务口（platform_gpu 探测）
pub(crate) const PLATFORM_PORT: u16 = 8000;
/// 自托管 llama-server 口
pub(crate) const SELFHOST_PORT: u16 = 11435;
/// Ollama 口
pub(crate) const OLLAMA_PORT: u16 = 11434;

/// Ollama 的 OpenAI 兼容入口（向导「本地模型」预设）
pub(crate) const OLLAMA_URL: &str = "http://127.0.0.1:11434/v1";
/// llama-server 自托管入口（model.yaml 本地条目）
pub(crate) const SELFHOST_URL: &str = "http://127.0.0.1:11435/v1";
/// vLLM / OpenAI 兼容入口（providers 适配器代码级默认）
pub(crate) const PROVIDERS_URL: &str = "http://127.0.0.1:8080/v1";

/// 环境变量覆盖：`AIRY_TUI_<NAME>_URL`，未设置或为空时回落到编译期默认值。
fn env_url(var: &str, default: &'static str) -> &'static str {
    let value = std::env::var(var).ok();
    match value {
        Some(v) if !v.trim().is_empty() => Box::leak(v.into_boxed_str()),
        _ => default,
    }
}

/// Ollama 入口（生产路径：向导「本地模型」预设读取）。
pub(crate) fn ollama_url() -> &'static str {
    use std::sync::OnceLock;
    static URL: OnceLock<&'static str> = OnceLock::new();
    URL.get_or_init(|| env_url("AIRY_TUI_OLLAMA_URL", OLLAMA_URL))
}

/// llama-server 自托管入口（环境可覆盖）。
pub(crate) fn selfhost_url() -> &'static str {
    use std::sync::OnceLock;
    static URL: OnceLock<&'static str> = OnceLock::new();
    URL.get_or_init(|| env_url("AIRY_TUI_SELFHOST_URL", SELFHOST_URL))
}

/// providers 适配器入口（环境可覆盖）。
pub(crate) fn providers_url() -> &'static str {
    use std::sync::OnceLock;
    static URL: OnceLock<&'static str> = OnceLock::new();
    URL.get_or_init(|| env_url("AIRY_TUI_PROVIDERS_URL", PROVIDERS_URL))
}
