// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use std::collections::VecDeque;

use crate::budget::MAX_DEDUPE_KEYS;

use super::super::*;

/// 事件流面板本地缓存上限（M5 W4）：查询节拍增量与本地合并两路数据
/// 保留最新 N 条（渲染 take 256，缓存留余量防抖动）。
const HALL_EVENTS_MAX: usize = 1024;

/// 去重键：file_id 非空时以其为键；无 file_id 的合成事件沿用既有行为
/// （不去重），避免用可能跨进程重启复位的 seq 作键造成误抑制。
fn event_key(e: &HallEvent) -> Option<&str> {
    (!e.file_id.is_empty()).then_some(e.file_id.as_str())
}

/// 时间线次序的第二关键字：gseq 是账本全局写序号（跨进程经水位线续接），
/// 同毫秒内跨类别写入时只有它能给出真实写序；旧事件缺 gseq 时退回目录内
/// seq（单类别内仍然正确，与 gateway 排序口径一致）。
fn event_order(e: &HallEvent) -> (u64, u64) {
    (if e.gseq > 0 { e.gseq } else { e.seq }, e.seq)
}

/// 合并本地事件与查询拉取事件（M5 W4）。
///
/// hall_events 保持升序（渲染层 rev 展示最新在前）；合并按 (ts_utc, gseq)
/// 稳定全局序（与 gateway hall.replay/hall.stream 同一排序口径），以
/// file_id 去重（事件文件 id 全局唯一）。每次查询拉取与本地缓存同形态
/// （gateway 侧 SSoT），此处即可用同一合并逻辑收敛。
///
/// `seen` 是跨轮次的有界去重键 LRU（§6.10 #5）：本地窗口只保留最新
/// HALL_EVENTS_MAX 条，窗口外的旧事件若被 RPC 全量重放，仅靠窗口内去重
/// 会重新入列并挤掉新事件；键 LRU 把重放挡在合并之前。容量
/// MAX_DEDUPE_KEYS，长会话不随事件总量爬坡。
fn merge_hall_events(
    local: &mut Vec<HallEvent>,
    incoming: Vec<HallEvent>,
    seen: &mut VecDeque<String>,
) {
    let mut fresh: Vec<HallEvent> = Vec::with_capacity(incoming.len());
    for ev in incoming {
        let dup = match event_key(&ev) {
            Some(k) => {
                seen.iter().any(|s| s.as_str() == k)
                    || fresh.iter().any(|f| f.file_id.as_str() == k)
            }
            None => false,
        };
        if !dup {
            fresh.push(ev);
        }
    }
    if !fresh.is_empty() {
        // 先排序再记键：LRU 按时间序淘汰，留下的是最新 256 个键
        fresh.sort_by(|a, b| {
            a.ts_utc
                .cmp(&b.ts_utc)
                .then_with(|| event_order(a).cmp(&event_order(b)))
        });
        for ev in &fresh {
            if let Some(key) = event_key(ev) {
                seen.push_back(key.to_string());
            }
        }
        while seen.len() > MAX_DEDUPE_KEYS {
            seen.pop_front();
        }
        local.extend(fresh);
        local.sort_by(|a, b| {
            a.ts_utc
                .cmp(&b.ts_utc)
                .then_with(|| event_order(a).cmp(&event_order(b)))
        });
        local.dedup_by(|a, b| !a.file_id.is_empty() && a.file_id == b.file_id);
    }
    if local.len() > HALL_EVENTS_MAX {
        let excess = local.len() - HALL_EVENTS_MAX;
        local.drain(..excess);
    }
}

impl App {
    /// hall 面板（看板/事件流）数据拉取：面板激活时按节拍下发查询帧。
    ///
    /// 看板 = hall.board（hall 事件任务 + 在线 agent）；
    /// 事件流 = hall.stream（全局 gseq 因果序，最新 512 条）。
    /// 观察面读统一走 D-15 query 帧：CLI 同步取值后回 query_result，应答按
    /// id 暂存，本函数摘取后更新面板缓存（不自建 SSE/HTTP 连接）。
    ///
    /// `due` 由主循环传入（`Beats::has(Beat::Hall)`）：拉取节拍归 L4 调度表，
    /// 此处不再自持 1s 节流时钟（0.1.18 §5A.3 W4）。
    pub fn poll_hall(&mut self, due: bool) {
        if self.active_panel != ActivePanel::Board && self.active_panel != ActivePanel::Events {
            return;
        }
        let want_board = self.active_panel == ActivePanel::Board;
        // 在途应答：摘到即落地；管道已退出则该请求永远不会应答，放弃等待
        if let Some(q_board) = self.hall_q {
            let id = if q_board { "hall.board" } else { "hall.stream" };
            match self.take_query(id) {
                Some(reply) => {
                    self.hall_q = None;
                    self.land_hall(q_board, reply);
                }
                None if !self.pipe_alive() => self.hall_q = None,
                // 上一请求仍在途：即使节拍到期也不重复下发（慢请求不丢）
                None => return,
            }
        }
        // 节拍门控：Beat::Hall 到期才发起拉取（事件流面板的刷新即此查询节拍）
        if self.hall_q.is_some() || !due {
            return;
        }
        let sent = if want_board {
            self.send_query("hall.board", "hall.board", &serde_json::json!({}))
        } else {
            self.send_query(
                "hall.stream",
                "hall.stream",
                &serde_json::json!({ "limit": 512 }),
            )
        };
        match sent {
            Ok(()) => self.hall_q = Some(want_board),
            Err(e) => {
                let id = if want_board {
                    "hall.board"
                } else {
                    "hall.stream"
                };
                self.set_hall_error(id, &e);
            }
        }
    }

    /// 查询应答落地：看板整体替换，事件流增量合并（按 file_id 去重入列）。
    fn land_hall(&mut self, board: bool, reply: Result<serde_json::Value, String>) {
        if board {
            let parsed = reply
                .and_then(|v| serde_json::from_value::<HallBoard>(v).map_err(|e| e.to_string()));
            match parsed {
                Ok(b) => {
                    self.hall_board = Some(b);
                    self.mark_landed(Lane::Panel);
                    self.clear_hall_error("hall.board");
                }
                Err(e) => {
                    self.set_hall_error("hall.board", &e);
                    log::warn!("hall.board 拉取失败: {}", e);
                }
            }
            return;
        }
        match reply {
            Ok(v) => {
                let evts: Vec<HallEvent> = v
                    .get("events")
                    .and_then(|e| serde_json::from_value(e.clone()).ok())
                    .unwrap_or_default();
                if !evts.is_empty() {
                    self.mark_landed(Lane::Panel);
                }
                merge_hall_events(&mut self.hall_events, evts, &mut self.hall_seen);
                self.clear_hall_error("hall.stream");
            }
            Err(e) => {
                self.set_hall_error("hall.stream", &e);
                log::warn!("hall.stream 拉取失败: {}", e);
            }
        }
    }

    /// hall 拉取失败：记录失败态（board.rs 区分"正在加载"与"失败/离线"）
    /// 并在状态变化时追加一条 F3 日志——内容相同不重复刷屏（离线时轮询
    /// 每秒重试一次，日志只记一次变化，文件日志仍逐条记录）。
    fn set_hall_error(&mut self, source: &str, err: &str) {
        let msg = format!("{} 拉取失败：{}", source, err);
        let changed = self.hall_error.as_deref() != Some(msg.as_str());
        self.hall_error = Some(msg.clone());
        if changed {
            self.add_log("ERROR", msg);
        }
    }

    /// hall 拉取成功：清除失败态；此前确有失败时记一条恢复日志（F3 可见）。
    fn clear_hall_error(&mut self, source: &str) {
        if self.hall_error.take().is_some() {
            self.add_log("INFO", format!("{} 恢复刷新", source));
        }
    }

    /// 请求下次节拍判定时立即拉取（F6/F7 进入面板、`/board`、`/events` 时调用）。
    ///
    /// 只置「有刷新需求」标志：由主循环取走（`take_hall_force`）并把 Hall 节拍
    /// 提前到下一帧，拉取时刻仍由 L4 调度器裁决（0.1.18 §5A.3 W4 节拍权威）。
    pub fn force_hall_refresh(&mut self) {
        self.hall_force = true;
    }

    /// 取走 hall 显式刷新请求（读后清零）。主循环据此调用调度器的节拍提前。
    pub fn take_hall_force(&mut self) -> bool {
        std::mem::take(&mut self.hall_force)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一条最小 HallEvent（file_id 含 ts/seq，便于断言顺序）。
    fn evt(file_id: &str, ts_utc: &str, seq: u64, category: &str) -> HallEvent {
        HallEvent {
            file_id: file_id.to_string(),
            category: category.to_string(),
            task_id: "t1".to_string(),
            tenant_id: "default".to_string(),
            node_id: String::new(),
            ts_utc: ts_utc.to_string(),
            seq,
            gseq: seq,
            content: serde_json::json!({ "event": file_id }),
        }
    }

    #[test]
    fn merge_appends_sse_increments_after_pull() {
        /* RPC pull 快照（旧）→ SSE 增量（新）：合并后按 ts 升序，全部保留 */
        let mut local = vec![evt(
            "a.20260901T000000000.0001.json",
            "20260901T000000000",
            1,
            "progress",
        )];
        let incoming = vec![
            evt(
                "b.20260901T000000100.0001.json",
                "20260901T000000100",
                1,
                "result",
            ),
            evt(
                "c.20260901T000000200.0001.json",
                "20260901T000000200",
                1,
                "result",
            ),
        ];
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, incoming, &mut seen);
        assert_eq!(local.len(), 3);
        assert_eq!(local[2].file_id, "c.20260901T000000200.0001.json");
    }

    #[test]
    fn merge_dedups_overlap_between_pull_and_sse() {
        /* pull 兜底可能包含 SSE 已推事件：同 file_id 只保留一份 */
        let mut local = vec![
            evt(
                "a.20260901T000000000.0001.json",
                "20260901T000000000",
                1,
                "progress",
            ),
            evt(
                "b.20260901T000000100.0001.json",
                "20260901T000000100",
                1,
                "result",
            ),
        ];
        let incoming = vec![
            evt(
                "b.20260901T000000100.0001.json",
                "20260901T000000100",
                1,
                "result",
            ),
            evt(
                "c.20260901T000000200.0001.json",
                "20260901T000000200",
                1,
                "issue",
            ),
        ];
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, incoming, &mut seen);
        assert_eq!(local.len(), 3);
    }

    #[test]
    fn merge_sorts_out_of_order_increments() {
        /* SSE 重连回放偶发乱序：按 (ts_utc, gseq) 收敛 */
        let mut local = vec![evt(
            "c.20260901T000000200.0001.json",
            "20260901T000000200",
            1,
            "result",
        )];
        let incoming = vec![evt(
            "a.20260901T000000000.0001.json",
            "20260901T000000000",
            1,
            "progress",
        )];
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, incoming, &mut seen);
        assert_eq!(local.len(), 2);
        assert!(local[0].ts_utc < local[1].ts_utc);
    }

    #[test]
    fn merge_orders_same_millisecond_events_by_gseq() {
        /* seq 只在类别目录内计数，同毫秒跨类别会撞号；账本全局写序 gseq
         * 才是真实次序（与 gateway hall.replay 同一口径）。 */
        let ts = "20260901T000000100";
        let mut first = evt("a.json", ts, 2, "progress");
        first.gseq = 8;
        let mut second = evt("b.json", ts, 1, "result");
        second.gseq = 9;
        let mut local = vec![second];
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, vec![first], &mut seen);
        assert_eq!(local[0].file_id, "a.json");
        assert_eq!(local[1].file_id, "b.json");
    }

    #[test]
    fn merge_legacy_events_without_gseq_fall_back_to_seq() {
        /* 旧事件文件无 gseq：退回目录内 seq（单类别内仍然正确） */
        let ts = "20260901T000000200";
        let mut first = evt("a.json", ts, 1, "progress");
        first.gseq = 0;
        let mut second = evt("b.json", ts, 2, "progress");
        second.gseq = 0;
        let mut local = vec![second];
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, vec![first], &mut seen);
        assert_eq!(local[0].file_id, "a.json");
        assert_eq!(local[1].file_id, "b.json");
    }

    #[test]
    fn merge_trims_to_cap_keeping_newest() {
        /* 容量上限：超出保留最新（头部弹出，渲染层期望最新在尾） */
        let mut local: Vec<HallEvent> = Vec::new();
        for i in 0..(HALL_EVENTS_MAX + 50) {
            let ts = format!("20260901T{:06}000", 0);
            local.push(evt(&format!("f{}.json", i), &ts, i as u64, "progress"));
        }
        let mut seen: VecDeque<String> = VecDeque::new();
        merge_hall_events(&mut local, Vec::new(), &mut seen);
        assert_eq!(local.len(), HALL_EVENTS_MAX);
        // 保留的是最大 seq（最新）
        assert_eq!(local.last().unwrap().seq, (HALL_EVENTS_MAX + 49) as u64);
        assert_eq!(local.first().unwrap().seq, 50);
    }

    #[test]
    fn merge_dedup_keys_stay_bounded() {
        /* §6.10 #5：去重键 LRU 容量 256，长会话不随事件总量爬坡 */
        let mut local: Vec<HallEvent> = Vec::new();
        let mut seen: VecDeque<String> = VecDeque::new();
        let total = HALL_EVENTS_MAX + 50;
        let batch: Vec<HallEvent> = (0..total)
            .map(|i| {
                let ts = format!("20260901T{:06}000", i);
                evt(&format!("k{i}.json"), &ts, i as u64, "progress")
            })
            .collect();
        merge_hall_events(&mut local, batch, &mut seen);
        assert_eq!(seen.len(), MAX_DEDUPE_KEYS, "去重键应有界");
        assert_eq!(local.len(), HALL_EVENTS_MAX, "事件窗口仍有界");

        let newest = format!("k{}.json", total - 1);
        let count = |v: &[HallEvent], id: &str| v.iter().filter(|e| e.file_id == id).count();
        let ts = format!("20260901T{:06}000", total - 1);
        let replay = evt(&newest, &ts, (total - 1) as u64, "progress");
        merge_hall_events(&mut local, vec![replay], &mut seen);
        assert_eq!(local.len(), HALL_EVENTS_MAX, "近期重放不入列");
        assert_eq!(count(&local, &newest), 1, "近期重放不产生重复");

        let replay = evt("k0.json", "20260901T000000000", 0, "progress");
        merge_hall_events(&mut local, vec![replay], &mut seen);
        assert_eq!(local.len(), HALL_EVENTS_MAX, "窗口外重放不挤占容量");
        assert_eq!(seen.len(), MAX_DEDUPE_KEYS, "去重键重放后仍有界");
    }
}
