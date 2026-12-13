// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 工具审批通道（0.1.18 拆分自 client.rs）：tool.pending / tool.approve。
//
// 审批交互为尽力而为语义——网关**明确答复**「没有待审批」（error 节点或
// 空 result）时降级为空列表/false，不阻断对话主链路（工具循环自身有超时
// 与拒绝兜底）。但「没问到网关」（非 2xx）不在此列：降级成空列表等于向
// 用户谎称当前没有待审批，与守卫层 fail-open 同类，必须显式报错并带状态码。

use anyhow::{Context, Result};
use log::{debug, error, info};

use super::rpc_envelope;
use super::GatewayClient;
use super::PendingApproval;

impl GatewayClient {
    /// 列出 tool_d 当前 pending 审批请求（tool.pending，Claude Code 风格 permission prompt）。
    ///
    /// 返回待人工决议的请求列表（request_id/tool/agent/params）。gateway 转发
    /// tool_d.pending 的 result（内嵌 JSON 字符串或 {"pending":[...]}），此处
    /// 兼容两种形态；查询失败返回空列表（不阻断对话，审批交互尽力而为）。
    pub async fn list_pending_approvals(&self) -> Result<Vec<PendingApproval>> {
        let request = rpc_envelope(3, "tool.pending", serde_json::json!({}));
        let (status, body) = self.post_rpc(&request).await?;
        if !status.is_success() {
            error!("tool.pending: HTTP {} → {}", status.as_u16(), body);
            anyhow::bail!("tool.pending: HTTP {}", status.as_u16());
        }
        let json: serde_json::Value =
            serde_json::from_str(&body).context("Failed to parse pending approvals response")?;
        if json.get("error").is_some() {
            debug!("tool.pending returned error: {}", body);
            return Ok(Vec::new());
        }
        let Some(result) = json.get("result") else {
            return Ok(Vec::new());
        };
        // 形态 1: {"pending": [...]}
        if let Some(arr) = result.get("pending").and_then(|v| v.as_array()) {
            return Ok(
                serde_json::from_value(serde_json::Value::Array(arr.clone())).unwrap_or_default(),
            );
        }
        // 形态 2: result 本身是内嵌 JSON 字符串
        if let Some(s) = result.as_str() {
            if let Ok(inner) = serde_json::from_str::<serde_json::Value>(s) {
                if let Some(arr) = inner.get("pending").and_then(|v| v.as_array()) {
                    return Ok(
                        serde_json::from_value(serde_json::Value::Array(arr.clone()))
                            .unwrap_or_default(),
                    );
                }
                if let Ok(list) = serde_json::from_value::<Vec<PendingApproval>>(inner) {
                    return Ok(list);
                }
            }
        }
        // 形态 3: result 直接是数组
        if let Some(arr) = result.as_array() {
            return Ok(
                serde_json::from_value(serde_json::Value::Array(arr.clone())).unwrap_or_default(),
            );
        }
        Ok(Vec::new())
    }

    /// 决议一个 pending 审批请求（tool.approve）。
    ///
    /// `decision` ∈ {"allow", "always", "deny"}。成功返回 true；
    /// gateway 返回 error（如 request_id 已决议/不存在）时返回 false。
    pub async fn resolve_approval(&self, request_id: &str, decision: &str) -> Result<bool> {
        let request = rpc_envelope(
            4,
            "tool.approve",
            serde_json::json!({ "request_id": request_id, "decision": decision }),
        );
        let (status, body) = self.post_rpc(&request).await?;
        if !status.is_success() {
            error!("tool.approve: HTTP {} → {}", status.as_u16(), body);
            anyhow::bail!("tool.approve: HTTP {}", status.as_u16());
        }
        let json: serde_json::Value =
            serde_json::from_str(&body).context("Failed to parse approve response")?;
        if json.get("error").is_some() {
            debug!("tool.approve error: {}", body);
            return Ok(false);
        }
        info!(
            "tool.approve OK (request_id={}, decision={})",
            request_id, decision
        );
        Ok(true)
    }
}
