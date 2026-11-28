// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// L7 预算常量 SSoT（0.1.19 TUI 建设方案 §5.3）。
//
// 一切有界：渲染、投影、缓存、队列、输入输出五域的界值全部登记于此，
// 各实现模块只引用本模块，禁止在别处复制同义字面量。界值不得为无界
// 表达（0 / usize::MAX），也不得随手调大——调界属于方案变更，须先改
// 方案再改此文件。
//
// 分域与消费点（括号内为落点，随 L7 各域生长逐一接线）：
//   渲染 / 帧   engine/sched（帧窗、帧预算）、ui/term（写帧、思考预览）、
//               main（首帧预算）、keys（leader 提示）
//   投影窗口    panels/chat（turn / cell 投影上限）
//   缓存        engine/cache（解析缓存）、term（宽度缓存、OSC52）、
//               panels/events（去重键）
//   队列 / 历史 app（会话与日志）、panels/chat（保留回合）、gccp（问询单）
//   输入 / 输出 main（粘贴折叠、双击退出）、client（流式发布节拍）
//
// 裁剪语义（§5.3）：超 MAX_TOOL_TEXT_BYTES 时保留头尾各半，中间插入
// "\n… [truncated: N bytes total] …\n"，按 UTF-8 字节安全截断，并记
// originalBytes 供增量合并前缀对齐。
//
// 未接线常量在对应机制落地前暂无消费点；集中登记是 §5.3 的明确要求，
// 故本模块允许 dead_code，但不得借此放入无界或演示性常量。
#![allow(dead_code)]

// ── 渲染 / 帧 ────────────────────────────────────────────────────────────

/// 最小成帧间隔（ms）：帧界合并的硬下限，对应 §5.2 机制 #3。
pub(crate) const MIN_RENDER_INTERVAL_MS: u64 = 16;
/// 单次写帧字符上限（1MiB）：超出分片写出，避免超长转义序列阻塞终端。
pub(crate) const MAX_RENDER_WRITE_CHARS: usize = 1024 * 1024;
/// thinking 折叠态预览字符数（§6.1 #3）。
pub(crate) const THINKING_PREVIEW_MAX_CHARS: usize = 2_000;
/// 首帧预算（ms）：超过即记降级日志（§6.1 #1）。
pub(crate) const FIRST_FRAME_BUDGET_MS: u64 = 100;
/// leader 键提示浮层延迟（ms，§6.4 #7）。
pub(crate) const LEADER_HINT_DELAY_MS: u64 = 500;
/// 终端能力探测窗口（ms，§5.5 #1）：OSC11/DEC2031 应答等待上限，与首帧并发。
pub(crate) const CAP_PROBE_TIMEOUT_MS: u64 = 250;

/// `--resume` 等待记忆水合的上限（毫秒）。
///
/// 启动期镜像为空，恢复动作必须等水合完成；但网关/守护不可用时不能
/// 无限等待——到点用现有镜像兜底执行，并把实际恢复条数如实上报。
pub(crate) const RESUME_WAIT_MS: u64 = 8_000;

// ── 外壳行高（TUI 方案 §4.2 布局计划）────────────────────────────────────

/// 顶部系统状态条总高：状态文字 1 行 + 主色细分隔线 1 行。
pub(crate) const SHELL_STATUS_ROWS: u16 = 2;
/// 状态文字行数（品牌/连接/时钟）。
pub(crate) const SHELL_STATUS_TEXT_ROWS: u16 = 1;
/// 状态条下细分隔线行数。
pub(crate) const SHELL_STATUS_RULE_ROWS: u16 = 1;
/// 依赖降级横幅行数（单行常显）。
pub(crate) const SHELL_BANNER_ROWS: u16 = 1;
/// 主内容区最小高度：低于该值面板无法表达任何结构。
pub(crate) const SHELL_MAIN_MIN_ROWS: u16 = 3;
/// 工具审批条行数。
pub(crate) const SHELL_APPROVAL_ROWS: u16 = 2;
/// leader 提示浮层行数。
pub(crate) const SHELL_LEADER_ROWS: u16 = 1;
/// 输入栏常规高度（输入行 + 底部分隔线）。
pub(crate) const SHELL_INPUT_ROWS: u16 = 2;
/// 输入栏 IME 拼音态高度（输入行 + 候选区 + 分隔线）。
pub(crate) const SHELL_INPUT_IME_ROWS: u16 = 3;
/// 快捷键行高度。
pub(crate) const SHELL_SHORTCUT_ROWS: u16 = 1;
/// 终端最小可用宽度（列，TUI 方案 §6.9 #1）：低于该值改渲染友好提示，
/// 不再让布局在窄屏上崩坏；46 列同时是窄布局断点。
pub(crate) const MIN_TERM_COLS: u16 = 46;
/// 终端最小可用高度（行）：恰好容纳一屏完整外壳（状态条 + 主内容 +
/// 输入栏 + 快捷键行）。低于该值任何分区都无法表达。
pub(crate) const MIN_TERM_ROWS: u16 =
    SHELL_STATUS_ROWS + SHELL_MAIN_MIN_ROWS + SHELL_INPUT_ROWS + SHELL_SHORTCUT_ROWS;
/// 内联渲染视口行数（§5.5 #7）：备用屏不可用或显式内联时的回滚形态。
/// 渲染区锚定终端底部，历史输出留在滚动回滚区；实际高度取
/// `min(终端行数, 本常量)`，由 ratatui 内联视口自动收敛。
pub(crate) const INLINE_VIEWPORT_ROWS: u16 = 24;

// ── 投影窗口 ────────────────────────────────────────────────────────────

/// 首屏投影回合数上限（§5.1 拉模型）。
pub(crate) const MAX_INITIAL_TURNS: usize = 30;
/// 单回合物化 cell 上限：超出折叠为摘要（§6.10 #6 同源）。
pub(crate) const MAX_CELLS_PER_TURN: usize = 120;
/// 视口外投影回合上限（§6.10 #3）。
pub(crate) const MAX_PROJECTED_TURNS: usize = 60;
/// 投影 cell 总量上限：渲染树总规模的有界保证。
pub(crate) const MAX_PROJECTED_CELLS: usize = 1_000;

// ── 缓存 ────────────────────────────────────────────────────────────────

/// 宽度测量缓存条目上限（§5.1 cell diff）。
pub(crate) const WIDTH_CACHE_SIZE: usize = 512;
/// OSC52 编码后长度上限（§5.5 #4）：超出改走文件/剪贴板降级。
pub(crate) const MAX_OSC52_ENCODED_LENGTH: usize = 100_000;
/// 事件去重键上限（§6.10 #5）：防长会话内存爬坡。
pub(crate) const MAX_DEDUPE_KEYS: usize = 256;
/// 全文会话检索的命中行上限（X8-04b）：跳转表须有界，超出即截断。
pub(crate) const MAX_SEARCH_HITS: usize = 4_096;

// ── 队列 / 历史 ──────────────────────────────────────────────────────────

/// 视口外保留回合摘要数（§6.10 #3）。
pub(crate) const RETAINED_TURNS_LIMIT: usize = 8;
/// 同屏活跃 toast 上限（§6.3 #4）。
pub(crate) const MAX_ACTIVE_TOASTS: usize = 3;
/// toast 存活时长（ms，§6.3 #4）：到点自动消失。
pub(crate) const TOAST_TTL_MS: u64 = 1_500;

// ── 输入 / 输出 ──────────────────────────────────────────────────────────

/// 单次输出字符上限（64KiB）：与工具文本同界。
pub(crate) const MAX_OUTPUT_CHARACTERS: usize = 64 * 1024;
/// 工具文本落库上限（64KiB，§6.3 #6）：超限按裁剪语义折叠。
pub(crate) const MAX_TOOL_TEXT_BYTES: usize = 64 * 1024;
/// 双击退出窗口（ms，§6.5 #3）。
pub(crate) const DOUBLE_ESCAPE_WINDOW_MS: u64 = 500;
/// 实时发布节拍（ms）：流式增量（§6.6）、follow 浮标（§6.2 #5）、
/// busy 耗时统计（§6.7 #5）共用同一节拍。
pub(crate) const DEFAULT_LIVE_PUBLISH_INTERVAL_MS: u64 = 250;
/// 会话恢复回放节拍（ms，§6.1 #2）：历史逐条上屏，避免一次性灌满视口。
pub(crate) const REPLAY_INTERVAL_MS: u64 = 100;
/// 大粘贴折叠阈值（字节，§6.4 #3）：超过即折叠为占位。
pub(crate) const MAX_PASTE_FOLD_BYTES: usize = 16 * 1024;
/// 通知正文/标题字符上限（§5.5 #5）：超长截断，防超长 OSC 序列。
pub(crate) const NOTIFY_TEXT_MAX: usize = 120;

// ── 控制序列净化（§5.5 #8）───────────────────────────────────────────────

/// 字符串序列（OSC/DCS/PM/APC/SOS）单序列字符上限：超限视为未终止
/// 攻击向量，中止剥离回到地面态，避免吞掉后续正文。
pub(crate) const MAX_CTRL_STR_CHARS: usize = 4_096;
/// CSI 序列参数与中间字节上限：正常序列远低于该值，超限同样中止。
pub(crate) const MAX_CTRL_CSI_CHARS: usize = 64;

// ── 降级态与可观测性 ─────────────────────────────────────────────────────

/// 健康面板条目上限（§6.12 #3）。
pub(crate) const MAX_HEALTH_PANEL_ITEMS: usize = 16;
/// 错误聚合表条目上限（§6.13 #2/#4）。
pub(crate) const MAX_ERROR_AGG_ENTRIES: usize = 32;
/// 降级横幅恢复冷却（ms，§6.12 #6）：抖动期不闪烁。
pub(crate) const DEGRADED_BANNER_COOLDOWN_MS: u64 = 5_000;
/// 后端日志面板尾部读取行数上限（/dlogs，0.1.20 批次五）。
pub(crate) const BACKEND_TAIL_LINES: usize = 200;
/// 后端日志尾部读取字节窗口：只读文件末尾该量级，不整载大日志。
pub(crate) const BACKEND_TAIL_BYTES: u64 = 64 * 1024;
/// 后端日志面板刷新节拍（ms）：文件尾读按节拍，防紧密循环。
pub(crate) const BACKEND_REFRESH_MS: u64 = 3_000;
/// 工具轨迹面板单值截断长度（/trace，0.1.20 批次五）。
pub(crate) const TRACE_CLIP_CHARS: usize = 160;
/// /mem 命令检索命中条数上限（0.1.20 批次五）。
pub(crate) const MEM_HITS_MAX: usize = 5;
/// /mem 命中条目正文截断长度（0.1.20 批次五）。
pub(crate) const MEM_HIT_CLIP_CHARS: usize = 160;

// ── 存量界值（自各实现模块收编，行为零变化）──────────────────────────────

/// 调度空闲等待上限（ms）：无事件时最长挂起（engine/sched）。
pub(crate) const IDLE_WAIT_MS: u64 = 250;
/// 单帧时间预算（μs）：超限置降级态（engine/sched）。
pub(crate) const FRAME_BUDGET_US: u64 = 8_000;
/// 长历史稳态帧 p95 上限（μs，X2-27b / §23.9 #10）：5k 行量级历史下
/// 逐帧绘制耗时的统计上界，高于单帧即时预算以容纳偶发尖峰。
pub(crate) const FRAME_P95_BUDGET_US: u64 = 16_000;
/// 待办帧队列上限（engine/sched 背压）。
pub(crate) const FRAME_QUEUE_CAP: usize = 64;
/// 帧率上限（engine/sched，`AIRY_TUI_MAX_FPS` 收敛上界）。
pub(crate) const MAX_FPS: u32 = 240;
/// 解析缓存条目上限（engine/cache）。
pub(crate) const COMPOSE_CACHE_ENTRIES: usize = 256;
/// 解析缓存字节上限（engine/cache）。
pub(crate) const COMPOSE_CACHE_BYTES: usize = 8 * 1024 * 1024;
/// 代码块渲染缓存条目上限（markdown/code）。
pub(crate) const CODE_CACHE_ENTRIES: usize = 64;
/// 代码块渲染缓存字节上限（markdown/code）。
pub(crate) const CODE_CACHE_BYTES: usize = 2 * 1024 * 1024;
/// 事件流单屏物化行数（panels/events）。
pub(crate) const MAX_EVENT_ROWS: usize = 256;
/// 看板单屏物化行数（panels/board）。
pub(crate) const MAX_BOARD_ROWS: usize = 64;
/// 会话消息保留上限（app）：超限淘汰最老消息。
pub(crate) const MAX_CHAT_MESSAGES: usize = 2_000;

// 界值自洽在编译期守护：任一关系被改坏即构建失败，不依赖测试是否被执行。
const _: () = {
    // 全部界值须为正：0 即无界（或退化为不可用），不得登记。
    assert!(MIN_RENDER_INTERVAL_MS > 0);
    assert!(MAX_RENDER_WRITE_CHARS > 0);
    assert!(THINKING_PREVIEW_MAX_CHARS > 0);
    assert!(FIRST_FRAME_BUDGET_MS > 0);
    assert!(LEADER_HINT_DELAY_MS > 0);
    assert!(CAP_PROBE_TIMEOUT_MS > 0 && CAP_PROBE_TIMEOUT_MS <= IDLE_WAIT_MS);
    assert!(MAX_INITIAL_TURNS > 0);
    assert!(MAX_CELLS_PER_TURN > 0);
    assert!(MAX_PROJECTED_TURNS > 0);
    assert!(MAX_PROJECTED_CELLS > 0);
    assert!(WIDTH_CACHE_SIZE > 0);
    assert!(MAX_OSC52_ENCODED_LENGTH > 0);
    assert!(MAX_DEDUPE_KEYS > 0);
    assert!(MAX_SEARCH_HITS > 0);
    assert!(RETAINED_TURNS_LIMIT > 0);
    assert!(MAX_ACTIVE_TOASTS > 0);
    assert!(TOAST_TTL_MS > 0);
    assert!(MAX_OUTPUT_CHARACTERS > 0);
    assert!(MAX_TOOL_TEXT_BYTES > 0);
    assert!(DOUBLE_ESCAPE_WINDOW_MS > 0);
    assert!(DEFAULT_LIVE_PUBLISH_INTERVAL_MS > 0);
    assert!(REPLAY_INTERVAL_MS > 0);
    assert!(MAX_PASTE_FOLD_BYTES > 0);
    assert!(NOTIFY_TEXT_MAX > 0 && NOTIFY_TEXT_MAX <= MAX_OUTPUT_CHARACTERS);
    assert!(MAX_CTRL_STR_CHARS > 0);
    assert!(MAX_CTRL_CSI_CHARS > 0 && MAX_CTRL_CSI_CHARS <= MAX_CTRL_STR_CHARS);
    assert!(MAX_HEALTH_PANEL_ITEMS > 0);
    assert!(MAX_ERROR_AGG_ENTRIES > 0);
    assert!(DEGRADED_BANNER_COOLDOWN_MS > 0);
    assert!(IDLE_WAIT_MS > 0);
    assert!(FRAME_BUDGET_US > 0);
    assert!(FRAME_P95_BUDGET_US >= FRAME_BUDGET_US);
    assert!(FRAME_QUEUE_CAP > 0);
    assert!(MAX_FPS > 0);
    assert!(COMPOSE_CACHE_ENTRIES > 0);
    assert!(COMPOSE_CACHE_BYTES > 0);
    assert!(CODE_CACHE_ENTRIES > 0);
    assert!(CODE_CACHE_BYTES > 0);
    assert!(MAX_EVENT_ROWS > 0);
    assert!(MAX_BOARD_ROWS > 0);
    assert!(MAX_CHAT_MESSAGES > 0);

    // 外壳行高：状态条由文字行与分隔线组成，IME 态输入栏须高于常规态，
    // 主内容最小高度不得低于输入栏——否则小终端下面板先于输入栏被压扁。
    assert!(SHELL_STATUS_TEXT_ROWS + SHELL_STATUS_RULE_ROWS == SHELL_STATUS_ROWS);
    assert!(SHELL_INPUT_IME_ROWS > SHELL_INPUT_ROWS);
    assert!(SHELL_MAIN_MIN_ROWS >= SHELL_INPUT_IME_ROWS);
    assert!(SHELL_BANNER_ROWS > 0 && SHELL_APPROVAL_ROWS > 0);
    assert!(SHELL_LEADER_ROWS > 0 && SHELL_SHORTCUT_ROWS > 0);
    // 最小可用尺寸须容纳一屏完整外壳，且窄布局断点不得低于最小宽度。
    assert!(MIN_TERM_COLS >= 40);
    assert!(MIN_TERM_ROWS >= SHELL_INPUT_IME_ROWS + SHELL_SHORTCUT_ROWS);
    // 内联视口须至少容纳一屏完整外壳（状态条 + 主内容 + IME 输入栏 + 键位行）。
    assert!(
        INLINE_VIEWPORT_ROWS
            >= SHELL_STATUS_ROWS + SHELL_MAIN_MIN_ROWS + SHELL_INPUT_IME_ROWS + SHELL_SHORTCUT_ROWS
    );

    // 帧界：最小成帧间隔不得长于发布节拍，单帧预算须落在间隔之内。
    assert!(MIN_RENDER_INTERVAL_MS <= DEFAULT_LIVE_PUBLISH_INTERVAL_MS);
    assert!(FRAME_BUDGET_US <= MIN_RENDER_INTERVAL_MS * 1_000);

    // 投影界：单回合 cell 不得超出总量，首屏不得超出可投影回合。
    assert!(MAX_PROJECTED_CELLS >= MAX_CELLS_PER_TURN);
    assert!(MAX_PROJECTED_TURNS >= MAX_INITIAL_TURNS);
    assert!(MAX_PROJECTED_TURNS > RETAINED_TURNS_LIMIT);

    // 输入输出界：粘贴折叠 ≤ 工具文本 ≤ 输出。
    assert!(MAX_PASTE_FOLD_BYTES <= MAX_TOOL_TEXT_BYTES);
    assert!(MAX_TOOL_TEXT_BYTES <= MAX_OUTPUT_CHARACTERS);

    // 缓存与队列界：去重键表不得大于解析缓存条目上限，行数层级须单调。
    assert!(MAX_DEDUPE_KEYS <= COMPOSE_CACHE_ENTRIES);
    assert!(MAX_EVENT_ROWS <= MAX_CHAT_MESSAGES);
    assert!(MAX_BOARD_ROWS <= MAX_EVENT_ROWS);
    assert!(MAX_ACTIVE_TOASTS <= MAX_ERROR_AGG_ENTRIES);
};
