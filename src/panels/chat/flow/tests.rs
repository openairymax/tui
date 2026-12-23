// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

/// 甘特式进度条：按完成比例填充 ▰/▱，边界（0/满/除零）安全。
#[test]
fn gantt_bar_fills_by_ratio() {
    assert_eq!(gantt_bar(0, 4, 8), "▱▱▱▱▱▱▱▱");
    assert_eq!(gantt_bar(4, 4, 8), "▰▰▰▰▰▰▰▰");
    assert_eq!(gantt_bar(2, 4, 8), "▰▰▰▰▱▱▱▱");
    // 除零 / 零宽：安全返回空
    assert_eq!(gantt_bar(1, 0, 8), "");
    assert_eq!(gantt_bar(1, 4, 0), "");
}

fn tl(kind: Kind, seq: u64, label: &str, state: &str) -> Entry {
    Entry {
        kind,
        seq,
        id: label.to_string(),
        label: label.to_string(),
        state: state.to_string(),
    }
}

fn row_text(line: &Line<'static>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// X6-02a：时间线按归并序成列，类别分支符与八态字形同时上屏。
#[test]
fn timeline_renders_order_and_glyphs() {
    let rows = [
        tl(Kind::Task, 1, "t1", "executing"),
        tl(Kind::Step, 2, "读取依赖", "planned"),
        tl(Kind::Tool, 3, "read", "ok"),
    ];
    let lines = timeline_lines(&rows, 80);
    assert_eq!(lines.len(), 4, "标题一行 + 三条目");
    assert!(row_text(&lines[0]).contains("时间线"));
    assert!(row_text(&lines[1]).contains("◈ ◐ t1"));
    assert!(row_text(&lines[2]).contains("├─ ◌ 读取依赖"));
    assert!(row_text(&lines[3]).contains("└─ ● read  ok"));
}

/// X6-02a：无条目时不占屏，也不留孤立标题。
#[test]
fn timeline_empty_emits_nothing() {
    assert!(timeline_lines(&[], 80).is_empty());
}

/// 节点状态短条：四态映射与标记一致。
#[test]
fn node_state_bar_maps_states() {
    use crate::gccp::NodeState;
    assert_eq!(node_state_bar(NodeState::Done), "▰▰▰▰");
    assert_eq!(node_state_bar(NodeState::Running), "▰▱▱▱");
    assert_eq!(node_state_bar(NodeState::Pending), "▱▱▱▱");
    assert_eq!(node_state_bar(NodeState::Failed), "✕✕✕✕");
}
