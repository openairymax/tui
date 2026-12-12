// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 降级态与可观测性投影（0.1.19 U12：TUI 建设方案 §6.12 六条 / §6.13 五条）。
//
// 分层：本文件属 L1 视图模型层——纯数据与纯函数，禁止 IO、加锁与时钟读取；
// 所有时刻由调用方注入（单调毫秒），状态机因此可在单测里确定性重放。
//
// 数据真实性：机制层当前不外发 degraded/restored 事件，健康表只由真实端到端
// 探测回填（gateway GET /health 与 {ns}.health_check RPC），不合成事件源；
// 错误聚合只吃真实错误串，分类不中一律落 unknown，不猜测成因。
//
// 三面职责：
//   1. HealthTable：逐依赖可达性与最后成功时刻（§6.12 #3、§6.13 #3）。
//   2. Banner：单行降级横幅、恢复冷却与抖动抑制（§6.12 #1/#2/#6）。
//   3. ErrAgg：错误码去重聚合与有界淘汰（§6.13 #2/#4）。
// Timeline 负责时钟回拨检测与单调序修正（§6.13 #1），diag_report 负责
// 脱敏导出（§6.13 #5）：报告结构只含依赖名、状态、计数、时长与错误码，
// 不读取会话正文，也不携带原始错误串。
//
// 文件构成：本文件承载健康表与降级横幅（机制侧状态），错误成因、聚合、
// 时间线与诊断导出在 diag.rs，重导出后对外仍是 engine::health 一个面。

use crate::budget::{DEGRADED_BANNER_COOLDOWN_MS, MAX_HEALTH_PANEL_ITEMS};

mod diag;

pub(crate) use diag::{diag_report, dur_cn, ErrAgg, ErrEntry, Stamp, Timeline, UNREACH};
// `Cause` 只有 golden 与健康用例消费（均 cfg(test)），生产构建下再导出即
// 未使用导入，clippy -D warnings 判红。
#[cfg(test)]
pub(crate) use diag::Cause;

/// 依赖状态迁移（由 observe 返回，调用方据此决定是否记录事件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    /// 状态未变（含首次即正常的登记）。
    Same,
    /// 由可达转为不可达（含首次探测即失败）。
    Down,
    /// 由不可达恢复为可达。
    Up,
}

/// 单个依赖的探测状态。
#[derive(Debug, Clone)]
pub(crate) struct Dep {
    pub(crate) name: String,
    pub(crate) up: bool,
    pub(crate) last_ok_ms: Option<u64>,
    pub(crate) last_fail_ms: Option<u64>,
    pub(crate) fails: u32,
    pub(crate) flaps: u32,
}

impl Dep {
    fn new(name: &str, ok: bool, now_ms: u64) -> Self {
        Self {
            name: name.to_string(),
            up: ok,
            last_ok_ms: ok.then_some(now_ms),
            last_fail_ms: (!ok).then_some(now_ms),
            fails: u32::from(!ok),
            flaps: 0,
        }
    }

    /// 吸收一次探测结果，返回状态迁移。
    fn update(&mut self, ok: bool, now_ms: u64) -> Change {
        if ok {
            self.last_ok_ms = Some(now_ms);
            if self.up {
                return Change::Same;
            }
            self.up = true;
            self.flaps = self.flaps.saturating_add(1);
            return Change::Up;
        }
        self.last_fail_ms = Some(now_ms);
        self.fails = self.fails.saturating_add(1);
        if self.up {
            self.up = false;
            return Change::Down;
        }
        Change::Same
    }

    /// 人话状态（面板与诊断共用，不暴露内部通道名）。
    pub(crate) fn state(&self) -> &'static str {
        if self.up {
            "正常"
        } else {
            "不可达"
        }
    }

    /// 距上次成功的时长（单调毫秒）；从未成功则无值。
    pub(crate) fn ok_age(&self, now_ms: u64) -> Option<u64> {
        self.last_ok_ms.map(|t| now_ms.saturating_sub(t))
    }

    /// 距本次不可达起点的时长；可达时无值。
    pub(crate) fn down_age(&self, now_ms: u64) -> Option<u64> {
        if self.up {
            return None;
        }
        self.last_fail_ms.map(|t| now_ms.saturating_sub(t))
    }
}

/// 依赖健康表（条目有界，超限拒新增：依赖集合由机制层枚举，不随会话增长）。
#[derive(Debug, Default)]
pub(crate) struct HealthTable {
    deps: Vec<Dep>,
}

impl HealthTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 吸收一次端到端探测结果。
    pub(crate) fn observe(&mut self, name: &str, ok: bool, now_ms: u64) -> Change {
        if let Some(dep) = self.deps.iter_mut().find(|d| d.name == name) {
            return dep.update(ok, now_ms);
        }
        if self.deps.len() >= MAX_HEALTH_PANEL_ITEMS {
            return Change::Same;
        }
        self.deps.push(Dep::new(name, ok, now_ms));
        if ok {
            Change::Same
        } else {
            Change::Down
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Dep> {
        self.deps.iter().find(|d| d.name == name)
    }

    pub(crate) fn deps(&self) -> &[Dep] {
        &self.deps
    }

    /// 该依赖是否已知且不可达。未探测过的依赖不冒充降级。
    pub(crate) fn is_down(&self, name: &str) -> bool {
        self.get(name).is_some_and(|d| !d.up)
    }

    /// 是否存在任一降级依赖。
    pub(crate) fn degraded(&self) -> bool {
        self.deps.iter().any(|d| !d.up)
    }

    /// 最重降级依赖：取失败起点最早者（持续不可达时间最长）。
    /// 状态条与横幅只显示这一项，全量在 /health 面板。
    pub(crate) fn worst(&self) -> Option<&str> {
        self.deps
            .iter()
            .filter(|d| !d.up)
            .min_by_key(|d| d.last_fail_ms.unwrap_or(0))
            .map(|d| d.name.as_str())
    }
}

/// 降级横幅的一次同步结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BannerAct {
    /// 无变化。
    None,
    /// 横幅出现或切换目标（调用方仅重绘）。
    Show,
    /// 降级解除（调用方提示恢复并撤横幅）。
    Restored,
}

/// 单行降级横幅：常显最重依赖，恢复后进入冷却期抑制抖动重弹。
#[derive(Debug, Default)]
pub(crate) struct Banner {
    dep: Option<String>,
    text: String,
    remedy: String,
    since_ms: u64,
    cool_until_ms: u64,
    flaps: u32,
}

impl Banner {
    /// 按健康表最重依赖同步横幅状态。调用方在每轮探测落地后调用一次。
    pub(crate) fn sync(&mut self, worst: Option<&str>, now_ms: u64) -> BannerAct {
        match worst {
            Some(name) => {
                if self.dep.as_deref() == Some(name) {
                    return BannerAct::None;
                }
                // 已有横幅时直接切换目标：严重度排序变化不应留下旧文案。
                let switching = self.dep.is_some();
                if !switching && now_ms < self.cool_until_ms {
                    self.flaps = self.flaps.saturating_add(1);
                    return BannerAct::None;
                }
                self.show(name, now_ms);
                BannerAct::Show
            }
            None => {
                if self.dep.is_none() {
                    return BannerAct::None;
                }
                self.dep = None;
                self.text.clear();
                self.remedy.clear();
                self.cool_until_ms = now_ms.saturating_add(DEGRADED_BANNER_COOLDOWN_MS);
                BannerAct::Restored
            }
        }
    }

    fn show(&mut self, name: &str, now_ms: u64) {
        self.dep = Some(name.to_string());
        self.text = banner_text(name);
        self.remedy = remedy(name);
        self.since_ms = now_ms;
    }

    pub(crate) fn visible(&self) -> bool {
        self.dep.is_some()
    }

    pub(crate) fn dep(&self) -> Option<&str> {
        self.dep.as_deref()
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// 可一键复制的修复命令（真实存在的 airymaxrt 子命令）。
    pub(crate) fn remedy(&self) -> &str {
        &self.remedy
    }

    pub(crate) fn since_ms(&self) -> u64 {
        self.since_ms
    }

    /// 冷却期内被抑制的重弹次数（§6.12 #6，进健康面板）。
    pub(crate) fn flaps(&self) -> u32 {
        self.flaps
    }
}

fn banner_text(name: &str) -> String {
    match name {
        "llm" => "LLM 后端未连接 · 已切换本地降级路径".to_string(),
        "gateway" => "网关不可达 · 正在重连".to_string(),
        other => format!("{other} 不可达 · 功能降级"),
    }
}

fn remedy(name: &str) -> String {
    match name {
        "llm" => "airymaxrt logs llm_d".to_string(),
        _ => "airymaxrt doctor".to_string(),
    }
}

#[cfg(test)]
mod tests;
