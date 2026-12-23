// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

//! 本地推理端点目录（与 agentrt/commons/include/airy_defaults.h 同值）。
//!
//! 三处「本地」语义不同，禁止互相顶替：providers 适配器缺省 vLLM /
//! OpenAI 兼容口 8080；platform_gpu 探测平台加速服务口 8000；自托管
//! llama-server 用 11435，Ollama 保留 11434。
//!
//! O-90 收口：此前本文件同时导出 4 个端口常量与 3 个 URL 常量，其中
//! 只有 Ollama 预设真正消费；其余零引用死件已删除，仅保留唯一生产
//! 消费点（向导「本地模型」预设）与所需默认值。

/// Ollama 的 OpenAI 兼容入口（向导「本地模型」预设）
pub(crate) const OLLAMA_URL: &str = "http://127.0.0.1:11434/v1";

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
