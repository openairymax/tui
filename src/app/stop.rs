// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 暂停原因装配：run_end.stop_reason 是唯一事实源，轮次账只作用量后缀。

use crate::client::RunResponse;

/// N-7：暂停说明的原话。事实源是 run_end.stop_reason（与 rounds_used /
/// rounds_limit 同源）；旧引擎不带该键时按轮次预算兜底，措辞与 0.1.20 一致。
pub(super) fn stop_brief(r: &RunResponse) -> String {
    use agentrt_rs::run_stream::gen as g;
    let used = match (r.rounds_used, r.rounds_limit) {
        (Some(u), Some(l)) if l > 0 => format!("工具轮次 {u}/{l}"),
        (Some(u), _) => format!("已用工具轮次 {u}"),
        _ => String::new(),
    };
    let head = match r.stop_reason.as_deref() {
        Some(g::AIRY_RS_STOP_ROUNDS) => "工具轮次到达显式上限",
        Some(g::AIRY_RS_REASON_BUDGET) => "token 预算已用尽",
        Some(g::AIRY_RS_STOP_CANCELLED) => "本轮已被取消",
        _ => "工具轮次预算耗尽",
    };
    if used.is_empty() {
        head.to_string()
    } else {
        format!("{head}（{used}）")
    }
}

#[cfg(test)]
mod tests {
    use super::stop_brief;
    use crate::client::RunResponse;
    use agentrt_rs::run_stream::gen;

    /// N-7：暂停说明以 stop_reason 为准，轮次只作用量后缀；旧引擎缺键时
    /// 仍按 0.1.20 的轮次预算措辞兜底。
    #[test]
    fn follows_reason_and_falls_back_to_rounds() {
        let mut r = RunResponse {
            rounds_used: Some(8),
            rounds_limit: Some(8),
            ..Default::default()
        };
        assert_eq!(stop_brief(&r), "工具轮次预算耗尽（工具轮次 8/8）");

        r.stop_reason = Some(gen::AIRY_RS_STOP_ROUNDS.to_string());
        assert_eq!(stop_brief(&r), "工具轮次到达显式上限（工具轮次 8/8）");

        r.stop_reason = Some(gen::AIRY_RS_REASON_BUDGET.to_string());
        assert!(stop_brief(&r).starts_with("token 预算已用尽"));

        r.stop_reason = Some(gen::AIRY_RS_STOP_CANCELLED.to_string());
        assert!(stop_brief(&r).starts_with("本轮已被取消"));
    }
}
