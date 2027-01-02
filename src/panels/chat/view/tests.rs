// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;
use crate::app::MessageRole;

/// 构造隔离 App（守卫持 AIRY_HOME 与 test_env 锁至测试结束，
/// 与 app 模块既有测试同一范式）。
fn make_app() -> (App, crate::test_env::Home) {
    let home = crate::test_env::Home::new("chat-view");
    let app = App::new("agents/main.agent.yaml");
    (app, home)
}

/// 按 6 类角色循环造历史：System 长思考链触发折叠，连续工具触发 compact。
fn fill(app: &mut App, n: usize) {
    for i in 0..n {
        match i % 6 {
            0 => app.add_message(MessageRole::User, format!("question {i}")),
            1 => app.add_message(
                MessageRole::System,
                (0..12)
                    .map(|k| format!("thought segment {k}"))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            ),
            2 => app.add_message(MessageRole::ToolCall, format!("web_fetch q{i}")),
            3 => app.add_message(MessageRole::ToolCall, "shell_run ls -al".to_string()),
            4 => app.add_message(MessageRole::ToolResult, format!("{{\"ok\":{i}}}")),
            _ => app.add_message(
                MessageRole::Agent,
                format!("answer {i} with some length content here"),
            ),
        }
    }
}

/// 虚拟窗口 == 全量切片（折叠/分隔线/compact/滚动语义等价——
/// 0.1.9 W8 验收核心）。
#[test]
fn virtual_window_equals_full_slicing() {
    let (mut app, _h) = make_app();
    fill(&mut app, 1200);
    let mut view = ChatView::new();
    let all = view.layout(&app, 80, 30, true);
    assert!(all.total > app.messages.len() * 3, "总行数应远超视口");
    for scroll in [0u16, 1, 13, 777, u16::MAX] {
        app.scroll_offset = scroll;
        let win = view.layout(&app, 80, 30, false);
        let max_off = all.total.saturating_sub(30);
        assert_eq!(
            win.from_top,
            max_off.saturating_sub((scroll as usize).min(max_off)),
            "from_top(scroll={scroll})"
        );
        let end = (win.from_top + 30).min(all.total);
        assert_eq!(
            win.lines.len(),
            end - win.from_top,
            "窗口行数(scroll={scroll})"
        );
        assert_eq!(
            win.lines,
            all.lines[win.from_top..end],
            "虚拟窗口与全量切片不一致(scroll={scroll})"
        );
    }
}

/// X2-17a：同 id 内容变化必须重投影，不得复用旧行。
#[test]
fn changed_content_is_not_reused() {
    let (mut app, _h) = make_app();
    fill(&mut app, 60);
    let mut view = ChatView::new();
    let before = view.layout(&app, 80, 30, false);
    let at = app.messages.len() - 1;
    app.messages[at].content.push_str("\n\n追加一段以改变块高");
    let after = view.layout(&app, 80, 30, false);
    let text: String = after
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("追加一段以改变块高"), "内容变化应重投影");
    assert!(after.total > before.total, "块高变化应反映到总行数");
}

/// 行高缓存增量性：同尺寸第二帧零测量；新增仅测一条；变宽全量重测。
#[test]
fn height_cache_is_incremental() {
    let (mut app, _h) = make_app();
    fill(&mut app, 300);
    let mut view = ChatView::new();
    view.layout(&app, 80, 30, false);
    assert_eq!(view.measured, 300, "首帧每条测量一次");
    view.layout(&app, 80, 30, false);
    assert_eq!(view.measured, 300, "第二帧零测量（缓存全命中）");
    app.add_message(MessageRole::User, "one more".to_string());
    view.layout(&app, 80, 30, false);
    assert_eq!(view.measured, 301, "新增消息仅测量一条");
    view.layout(&app, 60, 30, false);
    assert_eq!(view.measured, 602, "宽度变化触发全量重测");
}

/// 队列挤位后窗口仍与全量一致（上限 2000 生效）。
#[test]
fn trim_keeps_window_aligned() {
    let (mut app, _h) = make_app();
    fill(&mut app, crate::app::MAX_CHAT_MESSAGES + 500);
    assert_eq!(
        app.messages.len(),
        crate::app::MAX_CHAT_MESSAGES,
        "队列上限挤位生效"
    );
    let mut view = ChatView::new();
    let all = view.layout(&app, 80, 30, true);
    let win = view.layout(&app, 80, 30, false);
    let end = (win.from_top + 30).min(all.total);
    assert_eq!(win.lines, all.lines[win.from_top..end]);
}

/// 缓存修剪：先测满 2000，再挤位新增 600 → 残留按最老现存 id 修剪。
#[test]
fn cache_prunes_trimmed_history() {
    let (mut app, _h) = make_app();
    fill(&mut app, crate::app::MAX_CHAT_MESSAGES);
    let mut view = ChatView::new();
    view.layout(&app, 80, 30, false);
    fill(&mut app, 600);
    view.layout(&app, 80, 30, false);
    assert!(
        view.heights.len() <= crate::app::MAX_CHAT_MESSAGES + CACHE_SLACK,
        "缓存修剪到上限: {}",
        view.heights.len()
    );
    let front_id = app.messages.front().expect("front").id;
    assert!(view.heights.contains_key(&front_id), "现存消息缓存保留");
}

/// U9（§6.10 #2）：单轮 cell 钳位——长答复只物化 120 行、末行为裁剪
/// 标记；展开态（Alt+O）取全量，总行数随之增长。
#[test]
fn cell_budget_clamps_single_turn() {
    let (mut app, _h) = make_app();
    app.add_message(
        MessageRole::Agent,
        (0..500)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n\n"),
    );
    let mut view = ChatView::new();
    let frame = view.layout(&app, 80, 30, true);
    let id = app.messages.back().expect("message").id;
    let (_, _, _, h) = view.heights.get(&id).copied().expect("height cached");
    assert_eq!(
        h as usize,
        crate::budget::MAX_CELLS_PER_TURN,
        "单轮块应钳到上限"
    );
    let text: Vec<String> = frame.lines.iter().map(|l| l.to_string()).collect();
    assert!(
        text.iter().any(|l| l.contains("已裁剪")),
        "钳位应留下裁剪标记"
    );

    app.browse_expanded = true;
    let full = view.layout(&app, 80, 30, true);
    let (_, _, _, h) = view.heights.get(&id).copied().expect("height cached");
    assert!(
        h as usize > crate::budget::MAX_CELLS_PER_TURN,
        "展开态应取全量: {h}"
    );
    assert!(full.total > frame.total, "展开后总行数应增长");
}

/// U9（§6.10 #2）：超高视口下物化总量受投影预算约束（≤1,000 行）。
#[test]
fn projection_budget_bounds_materialization() {
    let (mut app, _h) = make_app();
    for i in 0..60 {
        app.add_message(
            MessageRole::Agent,
            (0..100)
                .map(|k| format!("row {i}-{k}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    let mut view = ChatView::new();
    let all = view.layout(&app, 80, 4000, true);
    assert!(all.total > 4000, "前置条件：内容应远超视口");
    let win = view.layout(&app, 80, 4000, false);
    assert!(
        win.lines.len() <= crate::budget::MAX_PROJECTED_CELLS,
        "物化行数应受 cell 界约束: {}",
        win.lines.len()
    );
    assert!(win.lines.len() < all.total, "窗口应裁掉未读内容");
}

/// 窄屏空态渲染单行品牌（<44 列短路路径）。
#[test]
fn welcome_narrow_single_line() {
    let (app, _h) = make_app();
    let mut view = ChatView::new();
    let frame = view.layout(&app, 40, 12, false);
    let text: String = frame.lines.iter().map(|l| l.to_string()).collect();
    assert!(text.contains("AirymaxRT"), "窄屏欢迎行: {text}");
}

/// B2（0.1.18）V2.3 / V2.1：请求发出后的**任意一帧**尾部都已有可见受理
/// 状态与已耗时计数——零反馈窗口不存在；状态随流阶段演进为
/// 「思考中 → 生成中」，落定后状态行消失（不残留瞬态）。
#[test]
fn busy_tail_exposes_state_and_elapsed() {
    let (mut app, _h) = make_app();
    let mut view = ChatView::new();
    let text = |view: &mut ChatView, app: &App| {
        view.layout(app, 80, 30, true)
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };

    // 请求刚发出（begin_busy 语义）：首帧即受理 + 已耗时
    app.loading = true;
    app.busy_started = std::time::Instant::now();
    let t = text(&mut view, &app);
    let line = t
        .lines()
        .find(|l| l.contains("已受理"))
        .expect("busy 帧应有「已受理」状态行");
    assert!(
        line.trim_end().ends_with('s'),
        "受理状态行应附已耗时计数: {line:?}"
    );

    // 思考链增量到达 → 思考中（含字数）
    app.stream_reasoning = "推演".into();
    let t = text(&mut view, &app);
    assert!(t.contains("思考中"), "思考链到达应显示思考中: {t}");

    // 正文增量到达 → 生成中
    app.streaming_text = "答案".into();
    let t = text(&mut view, &app);
    assert!(t.contains("生成中"), "正文到达应显示生成中: {t}");

    // 落定：瞬态状态行随之消失
    app.loading = false;
    let t = text(&mut view, &app);
    assert!(
        !t.contains("已受理") && !t.contains("生成中"),
        "落定后不应残留状态行: {t}"
    );
}

/// §6.2 #3：thinking 块折叠态显示前 2,000 字符与「思考中 · N s」计时，
/// 超出部分折起；回合落定后自动收起，原文仅经 Alt+E 按需取用。
#[test]
fn thinking_preview_is_folded_and_bounded() {
    let (mut app, _h) = make_app();
    let mut view = ChatView::new();
    let text = |view: &mut ChatView, app: &App| {
        view.layout(app, 80, 30, true)
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };

    // 短链：预览原文 + 计时 + 全文入口，不出现折叠尾
    app.loading = true;
    app.busy_started = std::time::Instant::now();
    app.stream_reasoning = "先看火焰图".into();
    app.stream_reasoning_start =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(2));
    let t = text(&mut view, &app);
    assert!(t.contains("思考中 · 2s"), "应有思考计时: {t}");
    assert!(t.contains("先看火焰图"), "折叠态应显示预览原文: {t}");
    assert!(t.contains("Alt+E 查看全文"), "应留全文入口: {t}");
    assert!(!t.contains("已折叠"), "短链不应折叠: {t}");

    // 超长链：只显示前 2,000 字符，余量记入折叠尾
    app.stream_reasoning = format!("{}{}", "甲".repeat(2_000), "乙".repeat(500));
    let t = text(&mut view, &app);
    assert!(t.contains('甲'), "应显示预览首段: {t}");
    assert!(!t.contains('乙'), "超出预算的字符不得上屏: {t}");
    assert!(t.contains("已折叠 500 字"), "折叠余量应记账: {t}");

    // 落定：预览块自动收起（原文转入 last_reasoning 供 Alt+E）
    app.loading = false;
    app.stream_reasoning.clear();
    app.last_reasoning = Some("甲".repeat(2_000));
    let t = text(&mut view, &app);
    assert!(!t.contains('甲'), "落定后预览应收起: {t}");
    assert!(!t.contains("思考中"), "落定后不应残留思考状态: {t}");
}

/// 钳位按字符而非字节：四字节 emoji 恰在边界时不误判折叠，超一字才折叠。
#[test]
fn thinking_preview_clamps_by_chars() {
    let (mut app, _h) = make_app();
    let mut view = ChatView::new();
    let text = |view: &mut ChatView, app: &App| {
        view.layout(app, 80, 30, true)
            .lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };

    app.loading = true;
    app.busy_started = std::time::Instant::now();
    app.stream_reasoning_start = Some(std::time::Instant::now());
    app.stream_reasoning = "🙂".repeat(crate::budget::THINKING_PREVIEW_MAX_CHARS);
    let t = text(&mut view, &app);
    assert!(!t.contains("已折叠"), "恰在预算上不得折叠: {t}");
    assert!(!t.contains('\u{fffd}'), "字符边界不得切坏 UTF-8: {t}");

    app.stream_reasoning.push('中');
    let t = text(&mut view, &app);
    assert!(t.contains("已折叠 1 字"), "超一字即折叠: {t}");
}

/// U10（§6.10 #3）：视口外旧回合只保留行高摘要，完整块 ≤ 8；
/// 任意滚动位置物化缓存都有界，行高摘要覆盖全部历史。
#[test]
fn retained_cells_stay_bounded_across_scroll() {
    let (mut app, _h) = make_app();
    fill(&mut app, 400);
    let mut view = ChatView::new();
    let bound = crate::budget::MAX_PROJECTED_TURNS + RETAINED_TURNS_LIMIT;
    for scroll in [0u16, 1, 13, 777, u16::MAX] {
        app.scroll_offset = scroll;
        view.layout(&app, 80, 30, false);
        assert!(
            view.cells.len() <= bound,
            "物化缓存应有界(scroll={scroll}): {}",
            view.cells.len()
        );
    }
    assert_eq!(
        view.heights.len(),
        app.messages.len(),
        "每条历史仅留一行摘要"
    );
}

/// U10（§6.10 #3）：同视口第二帧零重投影；上滚离开缓存后按需重投影。
#[test]
fn retained_cells_reuse_on_revisit() {
    let (mut app, _h) = make_app();
    fill(&mut app, 120);
    let mut view = ChatView::new();
    view.layout(&app, 80, 30, false);
    let first = view.rendered;
    assert!(first > 0, "首帧应物化可见块");
    view.layout(&app, 80, 30, false);
    assert_eq!(view.rendered, first, "同视口第二帧零重投影");
    app.scroll_offset = 500;
    view.layout(&app, 80, 30, false);
    assert!(view.rendered > first, "上滚应重新投影旧回合");
}

/// IS-13：物化只发生在视口（及投影预算）内，离屏历史只留行高摘要。
#[test]
fn offscreen_blocks_stay_unmaterialized() {
    let (mut app, _h) = make_app();
    fill(&mut app, 1200);
    let mut view = ChatView::new();
    let budget = crate::budget::MAX_PROJECTED_TURNS as u64;
    view.layout(&app, 80, 30, false);
    let first = view.rendered;
    assert!(first > 0, "首帧应物化可见块");
    assert!(first <= budget, "首帧物化块数应受投影预算约束: {first}");
    assert!(
        first < app.messages.len() as u64 / 4,
        "离屏历史不得物化: {first} / {}",
        app.messages.len()
    );
    view.layout(&app, 80, 30, false);
    assert_eq!(view.rendered, first, "同视口不得重复物化");
    app.scroll_offset = u16::MAX;
    view.layout(&app, 80, 30, false);
    assert!(
        view.rendered - first <= budget,
        "跳转后新物化块数受预算约束: {}",
        view.rendered - first
    );
    assert!(
        view.rendered < app.messages.len() as u64 / 4,
        "累计物化仍应远离全量: {} / {}",
        view.rendered,
        app.messages.len()
    );
}

/// X2-17b：同视口第二帧不产生新行（复用率 1.0）；改末条内容后
/// 该块重新投影，复用率下降但仍小于 1。
#[test]
fn reuse_rate_tracks_row_reuse() {
    let (mut app, _h) = make_app();
    fill(&mut app, 1200);
    let mut view = ChatView::new();
    view.layout(&app, 80, 30, false);
    assert!(view.fresh > 0, "首帧应投影可见行");
    view.layout(&app, 80, 30, false);
    assert_eq!(view.fresh, 0, "同视口第二帧不得重新投影任何行");
    assert!(view.reused > 0, "第二帧应全部命中已物化块");
    assert_eq!(view.reuse_rate(), 1.0);

    let at = app.messages.len() - 1;
    app.messages[at].content.push_str("\n\n追加一段以改变块高");
    view.layout(&app, 80, 30, false);
    assert!(view.fresh > 0, "内容变化应重新投影该块");
    let rate = view.reuse_rate();
    assert!(rate > 0.5 && rate < 1.0, "复用率应下降但不塌陷: {rate}");
}
