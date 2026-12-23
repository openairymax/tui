// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

#[test]
fn action_segments_are_right_aligned_and_disjoint() {
    let area = Rect::new(0, 10, 100, 2);
    let acts = approval_actions(area);
    assert_eq!(acts[2].0.x + acts[2].0.width, 100);
    for pair in acts.windows(2) {
        let (a, _) = pair[0];
        let (b, _) = pair[1];
        assert!(a.x + a.width < b.x, "决议段不得重叠");
    }
}

#[test]
fn pick_maps_columns_to_same_segment() {
    let area = Rect::new(0, 10, 100, 2);
    for (idx, (r, want)) in approval_actions(area).into_iter().enumerate() {
        assert_eq!(approval_pick(area, r.x, 11), Some(want), "第 {idx} 段起点");
        assert_eq!(
            approval_pick(area, r.x + r.width - 1, 11),
            Some(want),
            "第 {idx} 段末列"
        );
    }
}

#[test]
fn title_row_and_gaps_do_not_decide() {
    let area = Rect::new(0, 10, 100, 2);
    assert_eq!(approval_pick(area, 99, 10), None);
    let (first, _) = approval_actions(area)[0];
    assert_eq!(approval_pick(area, first.x - 1, 11), None);
    assert_eq!(approval_pick(area, 99, 12), None);
}
