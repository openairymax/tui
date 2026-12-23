// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 记忆回包解析：mem.recent 结果、metadata、时间戳与 CLI 整轮还原。
// 解析层无 IO、无锁，供 memory 镜像与 skills 库共同复用。

use chrono::{Local, TimeZone};

use super::{MemoryRecord, MAX_RECORDS};

/// 解析 `mem.recent` 结果（按 created 升序，超窗截断）。无 records 字段
/// 返回 None（保持镜像现状）。
pub(super) fn parse_recent(result: &serde_json::Value) -> Option<Vec<MemoryRecord>> {
    let items = result.get("records").and_then(|v| v.as_array())?;
    let mut recs: Vec<(i64, MemoryRecord)> = Vec::with_capacity(items.len());
    for it in items {
        let data = it.get("data").and_then(|v| v.as_str()).unwrap_or("");
        if data.trim().is_empty() {
            continue;
        }
        let created = it.get("created_at").and_then(|v| v.as_i64()).unwrap_or(0);
        let md = parse_metadata(it.get("metadata"));
        let tags = md_str(&md, "tags")
            .or_else(|| md_str(&md, "kind"))
            .unwrap_or_else(|| "chat".to_string());
        // TUI 记录 metadata.role 为权威角色；CLI 记录无 role（整轮合写一条），
        // 按 CLI 格式还原为 user/assistant 两条——同一 mem_d 的忠实渲染。
        match md_str(&md, "role") {
            Some(role) => recs.push((
                created,
                MemoryRecord {
                    role,
                    content: data.to_string(),
                    timestamp: epoch_to_iso(created),
                    tags,
                    reasoning: md_str(&md, "reasoning"),
                    conv: md_str(&md, "conv"),
                },
            )),
            None => {
                let conv = md_str(&md, "conv");
                for r in split_cli_turn(created, data, &tags, conv.as_deref()) {
                    recs.push((created, r));
                }
            }
        }
    }
    recs.sort_by_key(|(t, _)| *t);
    let mut list: Vec<MemoryRecord> = recs.into_iter().map(|(_, r)| r).collect();
    if list.len() > MAX_RECORDS {
        let drain = list.len() - MAX_RECORDS;
        list.drain(..drain);
    }
    Some(list)
}

/// 还原 CLI 写入的组合轮记录为 user/assistant 两条。
///
/// CLI（`cli_chat_memory.c:cli_chat_mem_record_gw`）每轮以**单条** `mem.write`
/// 记录整轮：`data = "用户: <input>\nAgentRT: <reply>[\n[reasoning] <chain>]"`
/// 且 metadata 无 `role`。TUI 是共享记忆（同一 mem_d）的渲染层，若整轮按单条
/// `user` 呈现则角色错乱——故按该格式拆分还原；非该格式（旧 TUI 记录、
/// 或其它写入方）原样保留为单条。
pub(super) fn split_cli_turn(
    created: i64,
    data: &str,
    tags: &str,
    conv: Option<&str>,
) -> Vec<MemoryRecord> {
    const USER_PREFIX: &str = "用户: ";
    const ASSISTANT_SEP: &str = "\nAgentRT: ";
    const REASONING_SEP: &str = "\n[reasoning] ";
    let ts = epoch_to_iso(created);
    let single = |role: &str, content: &str, reasoning: Option<String>| MemoryRecord {
        role: role.to_string(),
        content: content.to_string(),
        timestamp: ts.clone(),
        tags: tags.to_string(),
        reasoning,
        // 会话归属由写入侧 metadata.conv 提供（0.1.21 S-P1-16）；旧 CLI
        // 记录无此字段，保持 None 不参与按会话还原。
        conv: conv.map(str::to_string),
    };
    let Some(rest) = data.strip_prefix(USER_PREFIX) else {
        return vec![single("user", data, None)];
    };
    let Some(pos) = rest.find(ASSISTANT_SEP) else {
        // 仅用户侧（无回复）——按 user 单条。
        return vec![single("user", rest, None)];
    };
    let user = &rest[..pos];
    let reply_part = &rest[pos + ASSISTANT_SEP.len()..];
    let (reply, reasoning) = match reply_part.find(REASONING_SEP) {
        Some(rp) => (
            &reply_part[..rp],
            Some(reply_part[rp + REASONING_SEP.len()..].to_string()),
        ),
        None => (reply_part, None),
    };
    vec![
        single("user", user, None),
        single("assistant", reply, reasoning),
    ]
}

/// 解析 gateway 返回的 metadata：mem.recent 以字符串回传（stored JSON），
/// 也容忍对象形式（内部旧路径）。供技能库（skills.rs）同一后端复用。
pub(crate) fn parse_metadata(v: Option<&serde_json::Value>) -> serde_json::Value {
    match v {
        Some(serde_json::Value::String(s)) => {
            serde_json::from_str(s).unwrap_or(serde_json::Value::Null)
        }
        Some(other) => other.clone(),
        None => serde_json::Value::Null,
    }
}

/// metadata 取字符串字段。供技能库（skills.rs）同一后端复用。
pub(crate) fn md_str(md: &serde_json::Value, key: &str) -> Option<String> {
    md.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

/// 解析 ISO 时间戳（YYYY-MM-DDTHH:MM:SS，本地时区墙钟）为 epoch 秒；失败返回 0。
///
/// 与 `push_impl` / `epoch_to_iso` 一致按本地时区解释（面板按本地时间展示）；
/// 返回值为绝对 epoch 秒，可与时区无关地与 `now` 相减算时效衰减。
pub(super) fn parse_ts(ts: &str) -> i64 {
    chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .and_then(|dt| Local.from_local_datetime(&dt).earliest())
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

/// epoch 秒 → 本地 ISO 时间戳（与 MemoryRecord.timestamp 同格式）。
/// 供技能库（skills.rs）同一后端复用。
pub(crate) fn epoch_to_iso(secs: i64) -> String {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_else(|| Local::now().format("%Y-%m-%dT%H:%M:%S").to_string())
}
