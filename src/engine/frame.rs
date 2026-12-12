// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 帧度量（IS-20 / X2-25 / X8-05 / X8-06）：环形采样 + 分位数 + 超预算判定。
//
// 分段口径（如实标注，不造不可测阶段）：ratatui 的 `Terminal::draw` 把 buffer
// diff 与后端编码写串在一起执行，双缓冲字段私有，外部只能整段计时。因此真正
// 可分离的分段只有四段：
//   Layout 渲染回调（App 构建整帧），主循环在闭包内打点；
//   Diff   `Terminal::draw` 中扣除后端写与 flush 的剩余部分（差异计算）；
//   Write  后端 `draw`（单元格编码 + 写系统调用），由 `engine::meter` 计时；
//   Flush  后端 `flush`，由 `engine::meter` 计时。
// X2-25 卡面列出的 compose / encode / present 三段在 ratatui 内不可再分：
// compose 与 encode 同属一次 backend draw，present 即 flush 收尾，故按
// §36.11.1 的同类口径登记为卡级偏差，不以虚构阶段充数。
//
// 缓冲在构造时一次性分配（`RING_CAP` 帧覆盖写），运行期零增长；报告按帧数
// 节拍输出 p50/p95/峰值，`AIRY_TUI_FRAME_LOG` 开启时逐帧写 JSONL 供离线复算。

use crate::budget::FRAME_BUDGET_US;

/// 环形缓冲槽数（X8-05a：1,024 帧覆盖写）。
pub(crate) const RING_CAP: usize = 1_024;

/// 报告节拍：每 N 成帧一条 info 日志（按帧数而非时间，确定性）。
pub(crate) const REPORT_EVERY: u64 = 512;

/// 微秒钳位：单帧耗时超过 u32 上限（约 71 分钟）无诊断意义，按上限截断。
pub(crate) fn usat(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// 单帧采样。`present_us` 为 `Terminal::draw` 全程，`write_us`/`flush_us`
/// 是其中的后端分段，故 `diff_us` 为差值而非独立观测。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sample {
    /// 自进程启动起的成帧序号（1 起）。
    pub frame: u64,
    /// 渲染回调耗时。
    pub layout_us: u32,
    /// `Terminal::draw` 全程耗时。
    pub present_us: u32,
    /// 后端写（编码 + 系统调用）耗时。
    pub write_us: u32,
    /// 后端 flush 耗时。
    pub flush_us: u32,
    /// 本帧触碰的单元格数（ratatui 只交出变化过的单元格）。
    pub cells: u32,
    /// 本帧写出的字节数（含控制序列）。
    pub bytes: u32,
}

impl Sample {
    /// 差异计算耗时（`present - write - flush`）；饱和减避免计时抖动下溢。
    pub(crate) fn diff_us(&self) -> u32 {
        self.present_us
            .saturating_sub(self.write_us)
            .saturating_sub(self.flush_us)
    }

    /// 整帧耗时：渲染回调 + `Terminal::draw` 全程。
    pub(crate) fn total_us(&self) -> u32 {
        self.layout_us.saturating_add(self.present_us)
    }

    /// 是否落在 §3.5 帧预算之外（8ms）。
    pub(crate) fn over_budget(&self) -> bool {
        u64::from(self.total_us()) > FRAME_BUDGET_US
    }
}

/// 分位结果（最近秩法）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pct {
    pub p50: u32,
    pub p95: u32,
    pub max: u32,
}

impl Pct {
    /// 由**已升序排序**的样本取分位；空样本返回全零。
    pub(crate) fn of(sorted: &[u32]) -> Self {
        let Some(&max) = sorted.last() else {
            return Self::default();
        };
        Self {
            p50: rank(sorted, 50),
            p95: rank(sorted, 95),
            max,
        }
    }
}

/// 最近秩：`rank = ceil(p/100 × n)`（1 起），钳到 `[1, n]`。
fn rank(sorted: &[u32], p: u32) -> u32 {
    let n = sorted.len();
    let r = (p as usize * n).div_ceil(100).max(1).min(n);
    sorted[r - 1]
}

/// 定长采样环：写满后覆盖最旧条目，容量与分配在构造期固定。
pub(crate) struct Ring {
    slots: Box<[Sample]>,
    next: usize,
    len: usize,
}

impl Ring {
    pub(crate) fn new() -> Self {
        Self {
            slots: vec![Sample::default(); RING_CAP].into_boxed_slice(),
            next: 0,
            len: 0,
        }
    }

    /// 覆盖写入一格并前移写指针。
    pub(crate) fn push(&mut self, sample: Sample) {
        self.slots[self.next] = sample;
        self.next = (self.next + 1) % RING_CAP;
        self.len = (self.len + 1).min(RING_CAP);
    }

    /// 当前样本数（≤ `RING_CAP`）。
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// 尚无样本。
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 按「最旧 → 最新」把指定字段抽到调用方缓冲，返回写入条数。
    /// 抽取而非借用：分位数需要就地排序，不能改动采样顺序。
    pub(crate) fn collect<F: Fn(&Sample) -> u32>(&self, pick: F, out: &mut [u32]) -> usize {
        let n = self.len.min(out.len());
        let start = (self.next + RING_CAP - n) % RING_CAP;
        for (i, slot) in out.iter_mut().enumerate().take(n) {
            *slot = pick(&self.slots[(start + i) % RING_CAP]);
        }
        n
    }
}

/// 帧度量器：采样环 + 超预算计数 + JSONL 出口。
pub(crate) struct Meter {
    ring: Ring,
    frames: u64,
    over: u64,
    log: Option<super::framelog::Log>,
}

impl Meter {
    pub(crate) fn new() -> Self {
        Self {
            ring: Ring::new(),
            frames: 0,
            over: 0,
            log: super::framelog::Log::from_env(),
        }
    }

    /// 记一帧。`sample.frame` 由本方法填写（调用方无需自持序号）。
    pub(crate) fn note(&mut self, mut sample: Sample) {
        self.frames = self.frames.wrapping_add(1);
        sample.frame = self.frames;
        if sample.over_budget() {
            self.over = self.over.saturating_add(1);
        }
        if let Some(log) = self.log.as_mut() {
            log.write(&sample);
        }
        self.ring.push(sample);
        if self.frames.is_multiple_of(REPORT_EVERY) {
            self.report();
        }
    }

    /// 成帧总数。
    pub(crate) fn frames(&self) -> u64 {
        self.frames
    }

    /// 超预算帧数。
    pub(crate) fn over(&self) -> u64 {
        self.over
    }

    /// 指定字段的分位统计（从采样环现算，不缓存）。
    fn pct(&self, pick: impl Fn(&Sample) -> u32) -> Pct {
        let mut buf = [0u32; RING_CAP];
        let n = self.ring.collect(pick, &mut buf);
        buf[..n].sort_unstable();
        Pct::of(&buf[..n])
    }

    /// 输出一条完整报告（节拍到期与退出前各一次）。
    pub(crate) fn report(&self) {
        if self.ring.is_empty() {
            return;
        }
        let total = self.pct(Sample::total_us);
        let layout = self.pct(|s| s.layout_us);
        let diff = self.pct(Sample::diff_us);
        let write = self.pct(|s| s.write_us);
        let flush = self.pct(|s| s.flush_us);
        let cells = self.pct(|s| s.cells);
        let bytes = self.pct(|s| s.bytes);
        log::info!(
            "engine/frame: 帧 {} 超预算 {} 窗口 {} 总 p50/{} p95/{} 峰/{}us",
            self.frames,
            self.over,
            self.ring.len(),
            total.p50,
            total.p95,
            total.max
        );
        log::info!(
            "engine/frame: 分段 p50/p95/峰 排版 {}/{}/{} 差异 {}/{}/{} 写 {}/{}/{} \
             flush {}/{}/{}us 单元格 p95/{} 峰/{} 字节 p95/{} 峰/{}",
            layout.p50,
            layout.p95,
            layout.max,
            diff.p50,
            diff.p95,
            diff.max,
            write.p50,
            write.p95,
            write.max,
            flush.p50,
            flush.p95,
            flush.max,
            cells.p95,
            cells.max,
            bytes.p95,
            bytes.max
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(total: u32) -> Sample {
        Sample {
            frame: 0,
            layout_us: total / 2,
            present_us: total - total / 2,
            write_us: 0,
            flush_us: 0,
            cells: 0,
            bytes: 0,
        }
    }

    /// X8-05a：写满后覆盖最旧，顺序仍为「最旧 → 最新」。
    #[test]
    fn ring_overwrites_oldest_and_keeps_order() {
        let mut ring = Ring::new();
        for i in 1..=(RING_CAP as u32 + 5) {
            ring.push(Sample {
                frame: u64::from(i),
                ..Sample::default()
            });
        }
        assert_eq!(ring.len(), RING_CAP, "容量固定，不得增长");
        let mut out = [0u32; RING_CAP];
        let n = ring.collect(|s| usat(s.frame), &mut out);
        assert_eq!(n, RING_CAP);
        assert_eq!(out[0], 6, "最旧样本为第 6 帧（前 5 帧被覆盖）");
        assert_eq!(out[RING_CAP - 1], RING_CAP as u32 + 5, "末位为最新帧");
    }

    /// X8-05b：不足容量时按实际条数返回，且不越界。
    #[test]
    fn ring_collects_partial_window() {
        let mut ring = Ring::new();
        ring.push(sample(100));
        ring.push(sample(200));
        let mut out = [0u32; RING_CAP];
        assert_eq!(ring.collect(Sample::total_us, &mut out), 2);
        assert_eq!(&out[..2], &[100, 200]);
    }

    /// 目标缓冲小于窗口时只填满缓冲，不得越界写。
    #[test]
    fn ring_collect_respects_smaller_buffer() {
        let mut ring = Ring::new();
        for i in 0..10 {
            ring.push(sample(i));
        }
        let mut out = [0u32; 4];
        assert_eq!(ring.collect(Sample::total_us, &mut out), 4);
        assert_eq!(out, [6, 7, 8, 9], "取最近 4 帧");
    }

    /// X8-06a：最近秩分位可离线复算。
    #[test]
    fn percentiles_match_nearest_rank() {
        let mut values: Vec<u32> = (1..=100).collect();
        values.sort_unstable();
        let p = Pct::of(&values);
        assert_eq!(p.p50, 50);
        assert_eq!(p.p95, 95);
        assert_eq!(p.max, 100);
        assert_eq!(Pct::of(&[]), Pct::default());
        assert_eq!(Pct::of(&[7]), Pct {
            p50: 7,
            p95: 7,
            max: 7
        });
    }

    /// 单帧总时长 = 排版 + draw；超预算以 8ms 为界，边界值不判超。
    #[test]
    fn budget_boundary_is_inclusive() {
        let at = sample(8_000);
        assert_eq!(at.total_us(), 8_000);
        assert!(!at.over_budget(), "恰好等于预算不算超");
        assert!(sample(8_001).over_budget());
    }

    /// 差异段为差值且不下溢（计时抖动时 write+flush 可能大于 present）。
    #[test]
    fn diff_saturates_on_clock_jitter() {
        let s = Sample {
            present_us: 100,
            write_us: 80,
            flush_us: 30,
            ..Sample::default()
        };
        assert_eq!(s.diff_us(), 0, "不得下溢成巨值");
    }

    /// 帧序号由 Meter 自增，与采样内容无关。
    #[test]
    fn meter_numbers_frames_monotonically() {
        let mut meter = Meter::new();
        assert!(meter.log.is_none(), "未开启环境变量时不得落盘");
        for _ in 0..3 {
            meter.note(Sample::default());
        }
        assert_eq!(meter.frames(), 3);
        let mut out = [0u32; RING_CAP];
        let n = meter.ring.collect(|s| usat(s.frame), &mut out);
        assert_eq!(&out[..n], &[1, 2, 3]);
    }

    /// 超预算计数只累加超过 8ms 的帧。
    #[test]
    fn meter_counts_over_budget_frames() {
        let mut meter = Meter::new();
        meter.note(sample(1_000));
        meter.note(sample(9_000));
        assert_eq!(meter.over(), 1);
    }

    /// 环形缓冲不随帧数增长：3 倍容量后仍只保留最近 `RING_CAP` 帧。
    #[test]
    fn meter_memory_does_not_grow() {
        let mut meter = Meter::new();
        for _ in 0..RING_CAP * 3 {
            meter.note(Sample::default());
        }
        assert_eq!(meter.ring.len(), RING_CAP);
        assert_eq!(meter.frames(), (RING_CAP * 3) as u64);
    }
}
