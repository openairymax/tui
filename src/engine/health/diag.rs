// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 错误成因归类、错误聚合、时间线与脱敏诊断导出（0.1.21 拆分自 health.rs）。
//
// 与 health.rs 同属 L1 视图模型层：无 IO、无锁、无时钟读取；原始错误串
// 只在此处被归类，报告结构不携带原文。条目一律有界，淘汰进溢出桶。

use crate::budget::MAX_ERROR_AGG_ENTRIES;

use super::HealthTable;

/// 判定时钟回拨的容差：小于该幅度的抖动视为正常调度误差。
const CLOCK_SKEW_TOL_MS: u64 = 1_000;
const MS_PER_S: u64 = 1_000;
const S_PER_MIN: u64 = 60;
const MIN_PER_H: u64 = 60;

/// 错误成因（人话摘要 + 可行动修复命令）。字段全为静态串，聚合零分配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cause {
    pub(crate) code: &'static str,
    pub(crate) label: &'static str,
    pub(crate) remedy: &'static str,
}

const QUOTA: Cause = Cause {
    code: "quota",
    label: "后端限流，请稍后重试",
    remedy: "airymaxrt doctor",
};
const AUTH: Cause = Cause {
    code: "auth",
    label: "API Key 无效或未授权",
    remedy: "airymaxrt doctor",
};
const MODEL: Cause = Cause {
    code: "model",
    label: "模型不存在或未安装",
    remedy: "airymaxrt doctor",
};
const CONFIG: Cause = Cause {
    code: "config",
    label: "未配置可用模型，请先完成模型配置",
    remedy: "airymaxrt doctor",
};
const REJECT: Cause = Cause {
    code: "rejected",
    label: "模型服务拒绝了请求（API Key / 模型名 / 配额）",
    remedy: "airymaxrt doctor",
};
const TIMEOUT: Cause = Cause {
    code: "timeout",
    label: "请求超时，后端未响应",
    remedy: "airymaxrt logs llm_d",
};
pub(crate) const UNREACH: Cause = Cause {
    code: "unreachable",
    label: "无法连接后端服务",
    remedy: "airymaxrt logs llm_d",
};
const BACKEND: Cause = Cause {
    code: "backend",
    label: "后端服务内部错误",
    remedy: "airymaxrt logs llm_d",
};
const UNKNOWN: Cause = Cause {
    code: "unknown",
    label: "未知错误，请查看日志",
    remedy: "airymaxrt doctor",
};

/// 把原始错误串归类为人话成因。顺序即优先级：先端点侧语义，后传输侧语义。
/// daemon 侧失败载荷已带中文摘要（fail_text），因此中文关键词与英文
/// 上游原文必须同时覆盖；否则结构化错误仍会落到 UNKNOWN（用户看到的
/// 「未知错误」）。
pub(crate) fn classify(raw: &str) -> Cause {
    let s = raw.to_ascii_lowercase();
    if has_any(&s, &["未配置可用模型", "未配置模型", "config_missing", "no model configured"]) {
        return CONFIG;
    }
    if has_any(&s, &["拒绝了请求", "provider_error"]) {
        return REJECT;
    }
    if has_any(
        &s,
        &["429", "rate limit", "quota", "too many requests", "限流", "配额"],
    ) {
        return QUOTA;
    }
    if has_any(
        &s,
        &[
            "401",
            "unauthorized",
            "invalid api key",
            "api key",
            "authentication",
            "鉴权",
            "未授权",
        ],
    ) {
        return AUTH;
    }
    if has_any(
        &s,
        &[
            "model not found",
            "no such model",
            "unknown model",
            "target not found",
            "模型不存在",
            "模型未安装",
        ],
    ) {
        return MODEL;
    }
    if has_any(&s, &["timed out", "timeout", "deadline exceeded", "超时"]) {
        return TIMEOUT;
    }
    if has_any(
        &s,
        &[
            "connection refused",
            "connection reset",
            "connect error",
            "failed to connect",
            "broken pipe",
            "unexpected eof",
            "connection closed",
            "unreachable",
            "不可达",
            "无法连接",
        ],
    ) {
        return UNREACH;
    }
    if has_any(
        &s,
        &[
            " 500",
            " 502",
            " 503",
            " 504",
            "internal server error",
            "bad gateway",
            "service unavailable",
            "后端服务内部错误",
        ],
    ) {
        return BACKEND;
    }
    UNKNOWN
}

fn has_any(s: &str, pats: &[&str]) -> bool {
    pats.iter().any(|p| s.contains(p))
}

/// 聚合后的单类错误。
#[derive(Debug, Clone)]
pub(crate) struct ErrEntry {
    pub(crate) code: &'static str,
    pub(crate) label: &'static str,
    pub(crate) remedy: &'static str,
    pub(crate) count: u32,
    pub(crate) first_ms: u64,
    pub(crate) last_ms: u64,
}

/// 错误聚合表：同一错误码连续重复聚合为 ×N；条目有界，最旧条目并入溢出桶。
#[derive(Debug, Default)]
pub(crate) struct ErrAgg {
    items: Vec<ErrEntry>,
    overflow: u32,
}

impl ErrAgg {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 记录一条原始错误，返回其归类（调用方用于错误卡片）。
    pub(crate) fn record(&mut self, raw: &str, now_ms: u64) -> Cause {
        let cause = classify(raw);
        self.record_cause(cause, now_ms);
        cause
    }

    pub(crate) fn record_cause(&mut self, cause: Cause, now_ms: u64) {
        if let Some(e) = self.items.iter_mut().find(|e| e.code == cause.code) {
            e.count = e.count.saturating_add(1);
            e.last_ms = now_ms;
            return;
        }
        if self.items.len() >= MAX_ERROR_AGG_ENTRIES.saturating_sub(1) {
            if let Some(idx) = self.oldest() {
                let gone = self.items.remove(idx);
                self.overflow = self.overflow.saturating_add(gone.count);
            }
        }
        self.items.push(ErrEntry {
            code: cause.code,
            label: cause.label,
            remedy: cause.remedy,
            count: 1,
            first_ms: now_ms,
            last_ms: now_ms,
        });
    }

    fn oldest(&self) -> Option<usize> {
        self.items
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.last_ms)
            .map(|(i, _)| i)
    }

    pub(crate) fn entries(&self) -> &[ErrEntry] {
        &self.items
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// 并入溢出桶的历史错误次数（条目被淘汰时累加）。
    pub(crate) fn overflow(&self) -> u32 {
        self.overflow
    }

    /// 全部错误次数（命名条目 + 溢出桶）。
    pub(crate) fn total(&self) -> u32 {
        let named: u32 = self.items.iter().map(|e| e.count).sum();
        named.saturating_add(self.overflow)
    }
}

/// 一次时间注入的处理结果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// 单调序时刻（用于所有时序展示）。
    pub(crate) order_ms: u64,
    /// 本次注入检测到墙钟回拨并已修正。
    pub(crate) corrected: bool,
}

/// 时间线：墙钟与单调钟配对，回拨时按单调序修正并累计异常量。
#[derive(Debug, Default)]
pub(crate) struct Timeline {
    last_wall: Option<u64>,
    order: u64,
    skew_ms: u64,
    corrections: u32,
}

impl Timeline {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 注入一对时刻（墙钟毫秒、单调毫秒），返回单调序时刻与修正标记。
    pub(crate) fn observe(&mut self, wall_ms: u64, mono_ms: u64) -> Stamp {
        let corrected = self
            .last_wall
            .is_some_and(|prev| wall_ms.saturating_add(CLOCK_SKEW_TOL_MS) < prev);
        if let Some(prev) = self.last_wall {
            if corrected {
                self.skew_ms = self.skew_ms.saturating_add(prev.saturating_sub(wall_ms));
                self.corrections = self.corrections.saturating_add(1);
            }
        }
        self.last_wall = Some(wall_ms);
        self.order = self.order.max(mono_ms);
        Stamp {
            order_ms: self.order,
            corrected,
        }
    }

    /// 回拨异常的人话标注；从未回拨则无值。
    pub(crate) fn note(&self) -> Option<String> {
        if self.corrections == 0 {
            return None;
        }
        let secs = self.skew_ms.div_ceil(MS_PER_S);
        Some(format!("时钟已校准（回拨 ≈{secs}s），时序已按单调序修正"))
    }
}

/// 时长格式化：10s / 3m12s / 2h5m。
pub(crate) fn dur_cn(ms: u64) -> String {
    let secs = ms / MS_PER_S;
    if secs < S_PER_MIN {
        return format!("{secs}s");
    }
    let mins = secs / S_PER_MIN;
    if mins < MIN_PER_H {
        return format!("{}m{}s", mins, secs % S_PER_MIN);
    }
    format!("{}h{}m", mins / MIN_PER_H, mins % MIN_PER_H)
}

/// 诊断快照（§6.13 #5）：只含时间线异常、依赖健康与错误聚合，
/// 结构上不引用会话正文与密钥；原始错误串亦不入报告。
pub(crate) fn diag_report(
    stamp: &Stamp,
    timeline: &Timeline,
    health: &HealthTable,
    errs: &ErrAgg,
    wall_text: &str,
    now_ms: u64,
) -> String {
    let mut out = String::with_capacity(512);
    out.push_str("AirymaxRT 诊断快照\n");
    out.push_str(&format!("采集时刻：{wall_text}\n"));
    out.push_str(&format!("单调序：{}ms\n", stamp.order_ms));
    match timeline.note() {
        Some(note) => out.push_str(&format!("时间线：{note}\n")),
        None => out.push_str("时间线：正常\n"),
    }

    let down = health.deps().iter().filter(|d| !d.up).count();
    out.push_str(&format!(
        "依赖健康（{} 项，{} 项降级）\n",
        health.deps().len(),
        down
    ));
    for dep in health.deps() {
        let mark = if dep.up { "✓" } else { "✗" };
        let span = if dep.up {
            match dep.ok_age(now_ms) {
                Some(age) => format!("正常 · {} 前", dur_cn(age)),
                None => "正常".to_string(),
            }
        } else {
            match dep.down_age(now_ms) {
                Some(age) => format!("不可达 · {} 前起", dur_cn(age)),
                None => "不可达".to_string(),
            }
        };
        out.push_str(&format!(
            "  {mark} {} · {span}（失败 {} 次 / 抖动 {} 次）\n",
            dep.name, dep.fails, dep.flaps
        ));
    }

    out.push_str(&format!(
        "错误聚合（{} 类，共 {} 次）\n",
        errs.len(),
        errs.total()
    ));
    for e in errs.entries() {
        out.push_str(&format!(
            "  ×{} {} · {} · 最近 {} 前\n",
            e.count,
            e.code,
            e.label,
            dur_cn(now_ms.saturating_sub(e.last_ms))
        ));
    }
    if errs.overflow() > 0 {
        out.push_str(&format!("  其他合并 {} 次\n", errs.overflow()));
    }
    out
}
