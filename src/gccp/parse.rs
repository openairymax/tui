// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// GCCP/GRAD 输入输出解析子域（0.1.18 拆分自 gccp.rs）。
//
// 职责边界：LLM 输出 → 结构化问题列表（parse_questions）、用户输入 → 回答列表
// （parse_answers）、确认/完成指令识别与 [TASK:DONE] 标记处理。
//
// 容忍度纪律：LLM 输出与用户输入形态都不可控，解析一律「宽松匹配 + 剥离前缀」，
// 识别不出即返回空/ false，由调用方决定降级路径，禁止在此处 panic。

/// 从 LLM 输出解析问题列表。
///
/// 支持 "Q1: xxx"、"Q2: xxx"（大小写不敏感、可带空格）形式；
/// 返回 [(序号, 问题)]，序号即问题编号（1..=5）。
pub fn parse_questions(resp: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for line in resp.lines() {
        let line = line.trim();
        let b = line.as_bytes();
        if b.len() < 3 || (b[0] != b'Q' && b[0] != b'q') {
            continue;
        }
        // 读取编号数字（"Q1:" → 1），要求编号后紧跟冒号
        let mut i = 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == 1 || b.get(i) != Some(&b':') {
            continue;
        }
        let Ok(n) = line[1..i].parse::<u32>() else {
            continue;
        };
        if !(1..=5).contains(&n) {
            continue;
        }
        let body = line[i + 1..].trim().to_string();
        if !body.is_empty() {
            out.push((n, body));
        }
    }
    out.sort_by_key(|(n, _)| *n);
    out
}

/// 拆分用户对多问题的回答（每行一个，按序对应）。
///
/// 支持 "1: xxx" / "2: xxx" 前缀或纯行拆分；返回回答列表（去除空行）。
pub fn parse_answers(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in input.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // 剥离开头 "1:" / "A1:" / "1." 等序号前缀
        let stripped = strip_answer_prefix(t);
        out.push(stripped);
    }
    out
}

fn strip_answer_prefix(line: &str) -> String {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return line.to_string();
    }
    let mut i = 0;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b' ') {
        i += 1;
    }
    // 前缀形如 "1:" / "1." / "A1:"
    let lower = line[i..].trim_start().to_lowercase();
    if let Some(rest) = lower.strip_prefix(':') {
        return rest.trim().to_string();
    }
    if let Some(rest) = lower.strip_prefix('.') {
        return rest.trim().to_string();
    }
    // "A1:" 形式
    let t = line.trim_start();
    let lower_t = t.to_lowercase();
    if lower_t.starts_with('a') && lower_t.len() >= 2 && lower_t.as_bytes()[1].is_ascii_digit() {
        if let Some(idx) = t.find(':') {
            return t[idx + 1..].trim().to_string();
        }
    }
    line.to_string()
}

/// 用户输入是否为确认指令（GRAD 通过）
pub fn is_confirm(input: &str) -> bool {
    let t = input.trim().to_lowercase();
    matches!(
        t.as_str(),
        "确认" | "同意" | "ok" | "okay" | "yes" | "y" | "通过" | "确认执行"
    )
}

/// 用户输入是否为退出任务集准备阶段的指令（GCCP/GRAD）。
///
/// 服务端启发式或两段式澄清把一轮普通输入带入任务集准备流程后，用户
/// 必须能显式退出：否则五问/流程图确认会把后续每条输入都吃成答案，
/// 正常对话再也发不出去。
pub fn is_cancel_setup(input: &str) -> bool {
    let t = input.trim().to_lowercase();
    let t = t.trim_matches(['！', '!', '。', '.', ' ', '，', ',', '？', '?']);
    matches!(
        t,
        "取消" | "退出" | "放弃" | "取消任务" | "退出任务" | "不做了" | "cancel" | "quit"
    )
}

/// 用户输入是否为任务完成指令（触发任务收尾）
pub fn is_task_done_input(input: &str) -> bool {
    let t = input.trim().to_lowercase();
    let t = t.trim_matches(['！', '!', '。', '.', ' ', '，', ',']);
    matches!(
        t,
        "完成" | "已完成" | "任务完成" | "完毕" | "结束" | "done" | "finish" | "all done"
    )
}

/// 从 GRAD 输出解析机器可验证完成判据（`[CRITERIA]` 块）。
///
/// 返回规范化后的 JSON 数组字符串；块缺失、JSON 非法、条目字段不全或
/// 无有效条目时返回 None，由服务端判据门禁拒绝进入任务执行。
pub fn parse_criteria(resp: &str) -> Option<String> {
    let rest = resp.split_once("[CRITERIA]")?.1;
    // 弱模型常漏写闭合标签：无 [/CRITERIA] 时取块后全文再定位 JSON 数组。
    let raw = match rest.split_once("[/CRITERIA]") {
        Some((body, _)) => body,
        None => rest,
    };
    let raw = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .or_else(|| slice_json(raw))?;
    let items: Vec<&serde_json::Value> = match &parsed {
        serde_json::Value::Array(a) => a.iter().collect(),
        // 弱模型单条判据常省略外层数组，直接输出对象
        serde_json::Value::Object(_) => vec![&parsed],
        _ => return None,
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(v) = valid_criterion(item) {
            out.push(v);
        }
    }
    if out.is_empty() {
        return None;
    }
    serde_json::to_string(&out).ok()
}

/// 从带前后说明文字的块中截取 JSON 数组或对象。
fn slice_json(raw: &str) -> Option<serde_json::Value> {
    for (open, close) in [('[', ']'), ('{', '}')] {
        if let (Some(a), Some(b)) = (raw.find(open), raw.rfind(close)) {
            if a < b {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[a..=b]) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// 单条判据的字段校验与规范化（与服务端 verifier 判据格式对齐）。
fn valid_criterion(v: &serde_json::Value) -> Option<serde_json::Value> {
    let ty = v.get("type")?.as_str()?;
    let field = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .filter(|x| !x.trim().is_empty())
    };
    let mut o = serde_json::Map::new();
    match ty {
        "file" => {
            let path = field("path")?;
            if !path.starts_with('/') {
                return None;
            }
            o.insert("type".into(), "file".into());
            o.insert("path".into(), path.into());
            if let Some(c) = field("contains") {
                o.insert("contains".into(), c.into());
            }
        }
        "cmd" => {
            o.insert("type".into(), "cmd".into());
            o.insert("cmd".into(), field("cmd")?.into());
        }
        "service" => {
            let port = v.get("port")?.as_u64()?;
            if port == 0 || port > 65535 {
                return None;
            }
            o.insert("type".into(), "service".into());
            o.insert("port".into(), port.into());
        }
        "rpc" => {
            o.insert("type".into(), "rpc".into());
            o.insert("daemon".into(), field("daemon")?.into());
            o.insert("method".into(), field("method")?.into());
        }
        _ => return None,
    }
    Some(serde_json::Value::Object(o))
}

/// 剥离 [TASK:DONE] 标记及其所在行（展示用）。
///
/// C-17 起模型不再被要求输出该标记，完成判定改由服务端判据复核承担；
/// 保留剥离逻辑只为兼容旧会话回放中残留的标记，避免其污染正文。
pub fn strip_task_done(resp: &str) -> String {
    resp.lines()
        .filter(|l| !l.trim().contains("[TASK:DONE]"))
        .collect::<Vec<_>>()
        .join("\n")
}
