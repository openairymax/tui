// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// AgentRT gateway 通信客户端（TUI 侧）。
//
// 0.1.18 按职责域分文件（文件行数纪律：单文件 ≤800 行）：同一个
// `impl GatewayClient` 分散在子模块，子模块以 `use super::*` 继承本模块
// 的类型与私有字段，外部路径仍为 crate::client。分层如下：
//   - 本模块：连接构造、健康探针、同步 task.submit、取消、通用 rpc_call（传输骨架）
//   - complete：llm.complete 纯文本辅助轮（无工具、无任务台账）
//   - approval：tool.pending / tool.approve（尽力而为语义）
//   - stream：agent.run_stream 事件消费 + SSE 缓冲边界
//   - hall：hall.* 读侧 RPC + hall.watch 长连接
//   - types：wire → Rust 反序列化契约
//
// 传输层分工：agentrt-rs 协议客户端是流式执行轮与一元 JSON-RPC 的唯一通道
// （信封构造、端点与直发均不在 TUI 重写，X1-29a 退役目标）；reqwest 仅承担
// 健康探针与 hall.watch 长连接。

use anyhow::{Context, Result};
use log::{debug, error, info};
use reqwest::Client as HttpClient;
use std::time::{Duration, Instant};

mod approval;
mod complete;
mod hall;
mod stream;
mod types;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_rpc;

pub use stream::Unavailable;
pub use types::*;

/// Gateway API client for the TUI application.
///
/// reqwest::Client 内部为 Arc 连接池，Clone 成本低；后台任务需要
/// 独立的 client 副本发起 LLM 请求（与主循环渲染解耦）。
#[derive(Clone)]
pub struct GatewayClient {
    base_url: String,
    http: HttpClient,
    /// 协议客户端（agentrt-rs）：一元 JSON-RPC 与流式执行轮的传输/解码
    /// 唯一通道，TUI 不自带 wire 常量与 JSON-RPC 信封、SSE 解码实现。
    rs: agentrt_rs::Client,
}

impl GatewayClient {
    pub fn new(base_url: &str) -> Result<Self> {
        let base_url = base_url.trim_end_matches('/').to_string();
        let ua = format!("agentrt-tui/{}", env!("AIRY_RT_VERSION"));
        let http = HttpClient::builder()
            .timeout(Duration::from_secs(60))
            .user_agent(ua.clone())
            .build()
            .context("Failed to create HTTP client")?;
        // 一元 JSON-RPC 含 GCCP/GRAD 生成等慢轮：本地模型单轮可超 60 秒，
        // 短超时会把服务端仍在执行的工作误判为请求失败；长任务可经 task.cancel
        // 中止，超时只作兜底防连接永久悬挂。
        const RPC_TIMEOUT: Duration = Duration::from_secs(900);
        let rs = agentrt_rs::client::ClientBuilder::new(&base_url)
            .user_agent(&ua)
            .timeout(RPC_TIMEOUT)
            .build()
            .map_err(|e| anyhow::anyhow!("Failed to create protocol client: {e}"))?;

        Ok(Self { base_url, http, rs })
    }

    /// POST 一个一元 JSON-RPC 请求，返回（HTTP 状态码, 原始响应体）。
    ///
    /// 信封构造与直发由 agentrt-rs 协议客户端统一承载（X1-29a）：TUI 不再
    /// 自持信封版本串与第二套发送逻辑。状态判定仍交给调用方：
    /// 网关 5xx 返回非 JSON 错误页时，先拿到真实状态码才能把上游故障报成
    /// 传输错误，而不是「Failed to parse」这类误导排障方向的协议错误。
    async fn post_rpc(&self, method: &str, params: serde_json::Value) -> Result<(u16, String)> {
        let reply = self.rs.rpc_call(method, params).await?;
        Ok((reply.status, reply.body))
    }

    pub async fn health_check(&self) -> Result<HealthResponse> {
        // gateway 实际端点：GET /health → {"status":"healthy","service":"gateway"}
        let url = format!("{}/health", self.base_url);
        debug!("GET {}", url);
        // 健康检查必须快速失败（2s 超时），否则离线时阻塞 TUI 启动
        let resp = tokio::time::timeout(Duration::from_secs(2), self.http.get(&url).send())
            .await
            .context("Gateway health check timed out (2s)")??;
        let status = resp.status();
        let body = resp.text().await?;
        debug!("← health {} ({} bytes)", status, body.len());
        serde_json::from_str(&body).context("Failed to parse health response")
    }

    /// 发送对话/任务请求到 gateway（task.submit，与 CLI 同一提交面）。
    ///
    /// `model` 为 None 或空串时省略 model 字段：gateway 回落到
    /// env AIRY_AGENT_MODEL → 用户覆盖 $AIRY_CONFIG_DIR/model.yaml →
    /// 内置默认；最终 llm_d 无模型时再回落其 global.default_model。
    ///
    /// `session_id` 为客户端预分配的会话 ID（`sess_` 前缀，用于 Ctrl+X
    /// 调用 task.cancel 中止运行中请求）；None 时由网关生成。
    ///
    /// `agent` 为可选的 agent 编排 spec（JSON 对象，如 `{"role":"coding"}`）。
    /// task.submit 由服务端统一裁决编排与执行，spec 仅作提示透传；模式、
    /// 计划与终态以返回的 task_id/plan_id/status 为准。
    ///
    /// `history` 为可选的完整对话历史（OpenAI messages 数组，user/assistant
    /// 交替，含当前输入作为末条 user 消息）。携带时 gateway 以整个数组作为
    /// 工具循环的初始上下文（M1/M2 修复），否则退化为单条 prompt。
    ///
    /// `gccp_answers` 为 GCCP 两段式交互第二段的用户答案 JSON（可 None；
    /// 第一段 think.process 返回 gccp_need_interaction 后，客户端展示问题、
    /// 收集答案并以本参数重发同一 prompt 完成澄清闭环）。
    ///
    /// `mode` 为客户端显式声明的执行模式（可 None=auto 交服务端裁决）。
    /// 纯文本生成辅助轮（GCCP/GRAD/蒸馏）不经过本接口，统一走
    /// `complete_text`（llm.complete），避免工具与任务台账副作用。
    // 公开 API 签名稳定优先（WS-1 冻结）：业务参数为 gateway params
    // 的显式形态，压缩为参数结构体会破坏既有全部调用点。
    // 冻结入口保留供既有调用方/测试使用；生产路径改走 send_message_goal
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        prompt: &str,
        agent_file: &str,
        model: Option<&str>,
        mode: Option<&str>,
        session_id: Option<&str>,
        agent: Option<serde_json::Value>,
        history: Option<serde_json::Value>,
        gccp_answers: Option<&str>,
    ) -> Result<RunResponse> {
        self.send_message_goal(
            prompt,
            None,
            agent_file,
            model,
            mode,
            session_id,
            agent,
            history,
            gccp_answers,
        )
        .await
    }

    /// 与 `send_message` 相同，但将服务端模式裁决用的 `goal` 与发送给模型的
    /// 增强 `prompt` 分离：`goal` 缺省回落到 `prompt`（C-15 服务端裁决只应
    /// 看到用户原始目标，不能把系统上下文样板误判成长任务/操作动词）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_message_goal(
        &self,
        prompt: &str,
        goal: Option<&str>,
        agent_file: &str,
        model: Option<&str>,
        mode: Option<&str>,
        session_id: Option<&str>,
        agent: Option<serde_json::Value>,
        history: Option<serde_json::Value>,
        gccp_answers: Option<&str>,
    ) -> Result<RunResponse> {
        // gateway 采用 JSON-RPC（POST /），method=task.submit：与 CLI 同一
        // 提交面，任务身份与终态由服务端统一产生
        let goal = goal.filter(|g| !g.trim().is_empty()).unwrap_or(prompt);
        let mut params = serde_json::json!({
            "goal": goal,
            "prompt": prompt,
            "agent_file": agent_file,
            "client": "tui",
        });
        if let Some(m) = model {
            if !m.is_empty() {
                params["model"] = serde_json::Value::String(m.to_string());
            }
        }
        if let Some(md) = mode {
            if !md.is_empty() {
                params["mode"] = serde_json::Value::String(md.to_string());
            }
        }
        if let Some(sid) = session_id {
            if !sid.is_empty() {
                params["session_id"] = serde_json::Value::String(sid.to_string());
            }
        }
        if let Some(a) = agent {
            // 编排 spec 仅作提示：执行分支由 task.submit 的服务端模式裁决决定
            params["agent"] = a;
        }
        if let Some(h) = history {
            // 完整对话历史（OpenAI messages 数组）：gateway 透传为工具循环初始上下文
            params["messages"] = h;
        }
        if let Some(a) = gccp_answers {
            // GCCP 两段式交互第二段：用户答案 JSON（gateway 透传 think.process）
            if !a.is_empty() {
                params["gccp_answers"] = serde_json::Value::String(a.to_string());
            }
        }
        let start = Instant::now();
        info!(
            "POST {}/ (prompt_len={}, session={})",
            self.base_url,
            prompt.len(),
            session_id.unwrap_or("(网关生成)")
        );
        let (status, body) = self.post_rpc("task.submit", params).await?;
        let elapsed = start.elapsed();

        if !(200..300).contains(&status) {
            error!(
                "← task/submit FAILED: HTTP {} ({}ms) → {}",
                status,
                elapsed.as_millis(),
                body
            );
            // 2.3.4：完整 body 可能含 daemon 内部细节（路径/panic/响应原文），
            // 已写入日志（上方 error!）。界面错误链只保留状态码，body 不上屏。
            anyhow::bail!("Gateway error (HTTP {})", status);
        }

        // 解析 JSON-RPC：优先 result，出错时透出 error.message
        let json: serde_json::Value =
            serde_json::from_str(&body).context("Failed to parse run response")?;
        if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error");
            anyhow::bail!("Gateway error: {}", msg);
        }
        let result = json
            .get("result")
            .context("Missing result in JSON-RPC response")?;

        let response = result
            .get("response")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let session_id = result
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // D-11：result 同样携带 usage；界面 token 计数统一取 usage.total
        // （与流式 run_end 同一语义），tokens_used 仅作旧引擎回退。
        let usage = result
            .get(agentrt_rs::run_stream::gen::AIRY_RS_K_USAGE)
            .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok());
        let tokens_used = usage
            .as_ref()
            .map(|u| u.total)
            .filter(|t| *t > 0)
            .or_else(|| result.get("tokens_used").and_then(|v| v.as_u64()));
        let cost_usd = result.get("cost_usd").and_then(|v| v.as_f64());

        // 双思考轨迹（可选）：gateway 回传 think.process 的
        // {plan: DAG, feedback: GRAD 反馈, stats}，供对话面板展示
        let thinking = result.get("thinking").and_then(|v| v.as_object()).cloned();

        // GCCP 两段式交互（P-A）：think.process 第一段挂起时 gateway 回传
        // {gccp_need_interaction:1, gccp_questions:[...]}——客户端展示问题、
        // 收集答案后以 gccp_answers 重发同一 prompt（第二段完成澄清闭环）。
        let gccp_need_interaction = result
            .get("gccp_need_interaction")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || result
                .get("interaction_required")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        let gccp_questions: Vec<GccpQuestion> = result
            .get("gccp_questions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        // Agent 工具调用轨迹（可选）
        let tool_trace = result
            .get("tool_trace")
            .and_then(|v| serde_json::from_value::<Vec<ToolTrace>>(v.clone()).ok());

        // run_end 终态与续跑令牌（C-14-07）：状态迁移只认协议字段，不解析正文。
        let status = result
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let resume_token = result
            .get("resume_token")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let rounds_used = result.get("rounds_used").and_then(|v| v.as_i64());
        let rounds_limit = result.get("rounds_limit").and_then(|v| v.as_i64());

        // C-15/C-17：任务身份与门禁对象。同步面与流式面同源，界面只认
        // 协议字段；needs_intent/needs_criteria 表示零引擎、零工具调用，
        // 与 CLI 呈现同一张卡片。
        let text_of = |k: &str| {
            result
                .get(k)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let task_id = text_of("task_id");
        let plan_id = text_of("plan_id");
        let mode = text_of("mode");
        let mode_reason = text_of("mode_reason");
        let plan_unavailable = text_of("plan_unavailable");
        // 同步面门禁转译（与 stream.rs 的 task_state 帧同一语义）：task.submit
        // 的 needs_intent/needs_criteria 门禁对象即 result 本体（status 标记），
        // 不存在独立同名键——漏转译会把门禁静默吞成空回复。
        let needs_intent = result
            .get("needs_intent")
            .cloned()
            .or_else(|| (status.as_deref() == Some("needs_intent")).then(|| result.clone()));
        let needs_criteria = result.get("needs_criteria").cloned().or_else(|| {
            (status.as_deref() == Some(agentrt_rs::run_stream::gen::AIRY_RS_STATE_NEEDS_CRITERIA))
                .then(|| result.clone())
        });
        let verification = result.get("verification").cloned();
        let stop_reason = text_of("stop_reason");

        info!(
            "← task/submit OK ({}ms, {} tokens, task={})",
            elapsed.as_millis(),
            tokens_used.unwrap_or(0),
            task_id.as_deref().unwrap_or("-")
        );
        Ok(RunResponse {
            session_id,
            response,
            tokens_used,
            cost_usd,
            thinking,
            tool_trace,
            gccp_need_interaction,
            gccp_questions,
            status,
            resume_token,
            rounds_used,
            rounds_limit,
            stop_reason,
            usage,
            task_id,
            plan_id,
            mode,
            mode_reason,
            needs_intent,
            needs_criteria,
            plan_unavailable,
            verification,
        })
    }

    /// 中止运行中的 task.submit 请求（Ctrl+X 服务端配合）。
    ///
    /// 取消与提交同属一条会话时间线：agent.cancel 与 task.submit 共享
    /// agent_d 的按会话注册表；task.* 生命周期的 task.cancel 在 L-9
    /// 唯一任务协议收口时统一。
    ///
    /// gateway 侧运行中请求注册表置位 cancelled，工具循环轮次间检查后中断，
    /// 原请求返回 -32800 "Request cancelled by user"。
    pub async fn cancel_session(&self, session_id: &str) -> Result<()> {
        let params = serde_json::json!({ "session_id": session_id });
        let (status, body) = self.post_rpc("agent.cancel", params).await?;
        if !(200..300).contains(&status) {
            anyhow::bail!("agent.cancel HTTP {}: {}", status, body);
        }
        let json: serde_json::Value =
            serde_json::from_str(&body).context("Failed to parse cancel response")?;
        if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown");
            // 请求已完成（未找到活动条目）属于正常情况，仅记录
            debug!("agent.cancel: {}", msg);
            return Ok(());
        }
        info!("agent.cancel OK (session={})", session_id);
        Ok(())
    }

    /// 通用 JSON-RPC 调用（POST /），返回 result 节点（无 result 时返回 Null）。
    ///
    /// 公开给运维命令（/daemons /agents /tools /models /mem /rpc）复用；
    /// 方法须在 gateway 转发白名单内（agent.* / tool.* / llm.* / mem.* / hall.* 等）。
    ///
    /// 传输层失败（非 2xx）必须显式报出状态码：网关未启动/反代 502 时返回的
    /// 是 HTML 错误页，若只看解析结果，会把「网关不可用」显示成「响应格式
    /// 错误」，让用户排查错方向。响应体可能含守护内部细节，只写日志不上屏。
    pub async fn rpc_call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let (status, body) = self.post_rpc(method, params).await?;
        if !(200..300).contains(&status) {
            error!("{}: HTTP {} → {}", method, status, body);
            anyhow::bail!("{}: HTTP {}", method, status);
        }
        let json: serde_json::Value =
            serde_json::from_str(&body).context("Failed to parse JSON-RPC response")?;
        if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error");
            anyhow::bail!("{}: {}", method, msg);
        }
        Ok(json
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }
}
