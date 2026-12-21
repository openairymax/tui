// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// gateway JSON-RPC 直发面回归（X1-29a）：信封单点构造 + HTTP 状态诚实化。
//
// 用例以真实 TCP mock 驱动，锁定两条判据：
//   1. 网关 5xx（反代/守护未起的 HTML 错误页）必须报成带状态码的传输错误，
//      而不是「Failed to parse」这类会把排障引向协议层的假象；
//   2. 审批面的「没问到网关」不得降级成空列表/false（等于谎称无待审批），
//      只有网关明确答复的 error 节点才走尽力而为分支。
// 信封版本串由实现单点产出，本文件只断言开关字段，不重复书写 wire 常量。

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// 客户端请求原文句柄（信封形态断言用）。
type ReqLog = Arc<Mutex<Option<String>>>;

/// 起一次性 HTTP 服务器：accept 一个连接、读满请求后回放给定状态行与
/// 响应体，随后关闭。返回（根 URL, 请求原文句柄）。
fn spawn_http_once(status_line: &'static str, body: &'static str) -> (String, ReqLog) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local_addr");
    let req_log: ReqLog = Arc::new(Mutex::new(None));
    let sink = req_log.clone();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().expect("accept");
        let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut req: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        let head_end = loop {
            match conn.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => req.extend_from_slice(&buf[..n]),
            }
            if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        // 按 Content-Length 读满请求体：带未读数据 close 会让客户端收 RST。
        let len = req[..head_end]
            .split(|&b| b == b'\n')
            .find_map(|line| {
                let line = String::from_utf8_lossy(line);
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while req.len() < head_end + len {
            match conn.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => req.extend_from_slice(&buf[..n]),
            }
        }
        if let Ok(mut g) = sink.lock() {
            *g = Some(String::from_utf8_lossy(&req).to_string());
        }
        let resp = format!(
            "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            status_line,
            body.len(),
            body
        );
        let _ = conn.write_all(resp.as_bytes());
        let _ = conn.flush();
    });
    (format!("http://{}", addr), req_log)
}

#[tokio::test]
async fn rpc_ok_returns_result_node() {
    // 2xx 正常信封：rpc_call 只取 result 节点，调用方无需自辨信封层级。
    let (url, req) = spawn_http_once(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":0,"result":{"alive":true}}"#,
    );
    let client = GatewayClient::new(&url).expect("client 构造");
    let v = client
        .rpc_call("mem.recent", serde_json::json!({ "limit": 1 }))
        .await
        .expect("2xx 应返回 result");
    assert_eq!(v["alive"], true);
    let wire = req.lock().unwrap().clone().unwrap_or_default();
    assert!(wire.contains("\"jsonrpc\":\"2.0\""), "信封版本串: {wire}");
    assert!(wire.contains("\"method\":\"mem.recent\""), "方法名: {wire}");
}

#[tokio::test]
async fn rpc_5xx_reports_status_not_parse_error() {
    // 反代 502 返回 HTML：旧实现直接解析 body，报「Failed to parse」，
    // 把网关不可用误报成协议错误。现在必须报出状态码。
    let (url, _req) = spawn_http_once("502 Bad Gateway", "<html>bad gateway</html>");
    let client = GatewayClient::new(&url).expect("client 构造");
    let err = client
        .rpc_call("mem.recent", serde_json::json!({}))
        .await
        .expect_err("5xx 必须失败");
    let msg = err.to_string();
    assert!(msg.contains("mem.recent"), "错误指名方法: {msg}");
    assert!(msg.contains("HTTP 502"), "错误含状态码: {msg}");
    assert!(!msg.contains("Failed to parse"), "不得误报为解析失败: {msg}");
}

#[tokio::test]
async fn approval_5xx_is_not_reported_as_empty() {
    // 只有网关明确答复才算「没有待审批」；5xx 降级成空列表等于谎称无审批，
    // 属于守卫 fail-open 同类缺陷。
    let (url, _req) = spawn_http_once("500 Internal Server Error", "tool_d down");
    let client = GatewayClient::new(&url).expect("client 构造");
    let err = client
        .list_pending_approvals()
        .await
        .expect_err("5xx 不得降级为空列表");
    let msg = err.to_string();
    assert!(msg.contains("tool.pending"), "错误指名方法: {msg}");
    assert!(msg.contains("HTTP 500"), "错误含状态码: {msg}");
}

#[tokio::test]
async fn approve_5xx_is_not_reported_as_refusal() {
    // 决议请求没送到与「网关拒绝该决议」是两件事，不能都返回 false。
    let (url, _req) = spawn_http_once("503 Service Unavailable", "upstream offline");
    let client = GatewayClient::new(&url).expect("client 构造");
    let err = client
        .resolve_approval("req_1", "allow")
        .await
        .expect_err("5xx 不得降级为 false");
    let msg = err.to_string();
    assert!(msg.contains("tool.approve"), "错误指名方法: {msg}");
    assert!(msg.contains("HTTP 503"), "错误含状态码: {msg}");
}

#[tokio::test]
async fn complete_text_maps_content_and_usage() {
    // 纯文本辅助轮走 llm.complete：单条 user 消息、无 tools 字段、无任务参数，
    // 返回文本与 usage 映射进 RunResponse（与 task.submit 面分离）。
    let (url, req) = spawn_http_once(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":0,"result":{"choices":[{"role":"assistant","content":"[GRAD]ok"}],"total_tokens":42,"usage":{"prompt_tokens":30,"completion_tokens":12,"total_tokens":42},"cost_usd":0.001}}"#,
    );
    let client = GatewayClient::new(&url).expect("client 构造");
    let r = client
        .complete_text("prompt", Some("qwen3-0.6b"))
        .await
        .expect("2xx 应成功");
    assert_eq!(r.response, "[GRAD]ok");
    assert_eq!(r.tokens_used, Some(42));
    assert_eq!(r.usage.expect("usage 应解析").total, 42);
    assert_eq!(r.cost_usd, Some(0.001));
    assert!(r.task_id.is_none(), "辅助轮不产生任务身份");
    let wire = req.lock().unwrap().clone().unwrap_or_default();
    assert!(wire.contains("\"method\":\"llm.complete\""), "方法名: {wire}");
    assert!(wire.contains("\"role\":\"user\""), "消息角色: {wire}");
    assert!(wire.contains("\"model\":\"qwen3-0.6b\""), "模型透传: {wire}");
    assert!(!wire.contains("\"tools\""), "不得携带工具目录: {wire}");
    assert!(!wire.contains("\"mode\""), "不得携带任务模式: {wire}");
}

#[tokio::test]
async fn submit_declared_mode_reaches_params() {
    // task.submit 的 mode 字段透传契约保留（非辅助轮之外的显式声明场景）。
    let (url, req) = spawn_http_once(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":1,"result":{"response":"q"}}"#,
    );
    let client = GatewayClient::new(&url).expect("client 构造");
    let r = client
        .send_message("prompt", "default", None, Some("chat"), None, None, None, None)
        .await
        .expect("2xx 应成功");
    assert_eq!(r.response, "q");
    let wire = req.lock().unwrap().clone().unwrap_or_default();
    assert!(wire.contains("\"method\":\"task.submit\""), "方法名: {wire}");
    assert!(wire.contains("\"mode\":\"chat\""), "声明模式: {wire}");
}

#[tokio::test]
async fn submit_gate_frame_becomes_needs_intent() {
    // daemon 的 needs_intent 门禁对象即 result 本体（status 标记），不存在
    // 独立同名键；同步面必须与流式面 task_state 帧同一转译，否则门禁被
    // 静默吞成空回复。
    let (url, _req) = spawn_http_once(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":1,"result":{"status":"needs_intent","task_id":"task-9-1","mode":"task","message":"goal not confirmed","gccp_missing":["goal"]}}"#,
    );
    let client = GatewayClient::new(&url).expect("client 构造");
    let r = client
        .send_message("goal", "default", None, None, None, None, None, None)
        .await
        .expect("门禁帧不是错误");
    assert_eq!(r.status.as_deref(), Some("needs_intent"));
    let intent = r.needs_intent.expect("status 门禁应转译为 needs_intent");
    assert_eq!(intent["gccp_missing"][0], "goal");
    assert!(r.response.is_empty(), "门禁轮零引擎，正文应为空");
}

#[tokio::test]
async fn approval_error_node_keeps_best_effort() {
    // 对照面：网关明确答复 error 节点（如 request_id 已决议）仍按尽力而为
    // 降级，不把审批竞态升级成对话中断。
    let (url, _req) = spawn_http_once(
        "200 OK",
        r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32602,"message":"unknown request"}}"#,
    );
    let client = GatewayClient::new(&url).expect("client 构造");
    let ok = client
        .resolve_approval("req_gone", "allow")
        .await
        .expect("error 节点不算传输失败");
    assert!(!ok, "网关拒绝决议时返回 false");
}
