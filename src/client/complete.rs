// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 纯文本生成辅助轮通道（GCCP 提问 / GRAD 生成与修订 / 技能蒸馏）。
//
// 这些轮次只消费模型文本，不执行工具也不产生任务台账。经 task.submit
// 进入 agent_d 会产生任务记录并向模型暴露工具目录，弱模型会把提示词
// 当任务执行（例如调用 fs_write），导致文本里拿不到 GRAD 判据块。改走
// gateway 暴露的 llm.complete：单一 user 消息、无工具、无任务副作用。

use log::info;
use std::time::Instant;

use super::{GatewayClient, Result, RunResponse, Usage};

impl GatewayClient {
    /// 请求 llm.complete 完成一次纯文本生成，映射为 RunResponse。
    ///
    /// 只填充文本辅助轮消费的字段（response/usage/tokens_used/cost_usd），
    /// 其余任务字段保持缺省：无 session/task 身份、无工具轨迹。
    pub async fn complete_text(
        &self,
        prompt: &str,
        model: Option<&str>,
    ) -> Result<RunResponse> {
        let mut params = serde_json::json!({
            "messages": [{ "role": "user", "content": prompt }],
        });
        if let Some(m) = model {
            if !m.is_empty() {
                params["model"] = serde_json::Value::String(m.to_string());
            }
        }
        let start = Instant::now();
        info!(
            "POST {}/ llm.complete (prompt_len={})",
            self.base_url,
            prompt.len()
        );
        let result = self.rpc_call("llm.complete", params).await?;
        let response = result
            .pointer("/choices/0/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let total = result
            .pointer("/usage/total_tokens")
            .and_then(|v| v.as_u64())
            .or_else(|| result.get("total_tokens").and_then(|v| v.as_u64()));
        let usage = total.map(|t| Usage {
            total: t,
            source: "provider".to_string(),
        });
        let cost_usd = result.get("cost_usd").and_then(|v| v.as_f64());
        info!(
            "← llm.complete OK ({}ms, {} tokens)",
            start.elapsed().as_millis(),
            total.unwrap_or(0)
        );
        Ok(RunResponse {
            response,
            tokens_used: total,
            cost_usd,
            usage,
            ..Default::default()
        })
    }
}
