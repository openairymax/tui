// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::super::*;

impl App {
    /// /mem <关键词>：检索长期记忆并跟随 mem.get 补正文（0.1.20 批次五）。
    ///
    /// mem.search 只回 record_id + score（正文不随行），与 C CLI 同法逐条
    /// mem.get 补齐后在对话区呈现可读命中列表；失败原因原样回显，不臆造。
    /// 两段查询都经观察面 query 帧下发（mem.search / mem.get），应答由
    /// poll_mem 摘取，命令本身不再持有网关客户端。
    pub(in crate::app) fn cmd_mem_search(&mut self, query: &str) {
        if self.mem_q.is_some() {
            self.toast("记忆检索进行中，请稍候");
            return;
        }
        let params = serde_json::json!({ "query": query, "limit": MEM_HITS_MAX });
        match self.send_query("mem.search", "mem.search", &params) {
            Ok(()) => {
                self.mem_q = Some(MemStage::Search {
                    query: query.to_string(),
                    deadline_ms: self.clock_ms + MEM_TIMEOUT_MS,
                });
            }
            Err(e) => {
                self.add_message(MessageRole::System, format!("记忆检索失败：{e}"));
            }
        }
    }

    /// 推进 /mem 检索（主循环每帧调用）：search 应答 → 并行 get → 汇总渲染。
    pub fn poll_mem(&mut self) {
        match self.mem_q.take() {
            None => {}
            Some(MemStage::Search { query, deadline_ms }) => match self.take_query("mem.search") {
                Some(Ok(v)) => self.mem_begin_gets(query, v),
                Some(Err(e)) => {
                    self.add_message(MessageRole::System, format!("记忆检索失败：{e}"));
                }
                None if !self.pipe_alive() => {
                    self.add_message(MessageRole::System, "记忆检索失败：事件管道不可用".to_string());
                }
                None if self.clock_ms > deadline_ms => {
                    self.add_message(MessageRole::System, "记忆检索失败：检索超时".to_string());
                }
                None => {
                    self.mem_q = Some(MemStage::Search { query, deadline_ms });
                }
            },
            Some(st @ MemStage::Gets { .. }) => self.mem_collect_gets(st),
        }
    }

    /// search 应答落地：解析命中 id，逐条下发 mem.get（id 由序号派生）。
    fn mem_begin_gets(&mut self, query: String, v: serde_json::Value) {
        let raw = v
            .get("results")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();
        let total = v
            .get("total")
            .and_then(|t| t.as_u64())
            .unwrap_or(raw.len() as u64);
        let mut pending: Vec<(String, String, f64)> = Vec::new();
        for (i, h) in raw.iter().take(MEM_HITS_MAX).enumerate() {
            let Some(rid) = h.get("record_id").and_then(|r| r.as_str()) else {
                continue;
            };
            let score = h.get("score").and_then(|s| s.as_f64()).unwrap_or(0.0);
            let id = format!("mem.get.{i}");
            let params = serde_json::json!({ "record_id": rid });
            if let Err(e) = self.send_query(&id, "mem.get", &params) {
                self.add_message(MessageRole::System, format!("记忆检索失败：{e}"));
                return;
            }
            pending.push((id, rid.to_string(), score));
        }
        if pending.is_empty() {
            self.add_message(
                MessageRole::System,
                mem_hits_text(&MemHits {
                    query,
                    hits: Vec::new(),
                    total,
                }),
            );
            return;
        }
        self.mem_q = Some(MemStage::Gets {
            query,
            total,
            pending,
            hits: Vec::new(),
            deadline_ms: self.clock_ms + MEM_TIMEOUT_MS,
        });
    }

    /// mem.get 应答收集：全部到齐后渲染；缺应答则保留在途状态。
    fn mem_collect_gets(&mut self, st: MemStage) {
        let MemStage::Gets {
            query,
            total,
            mut pending,
            mut hits,
            deadline_ms,
        } = st
        else {
            return;
        };
        let mut i = 0;
        while i < pending.len() {
            if let Some(reply) = self.take_query(&pending[i].0) {
                let (_, rid, score) = pending.remove(i);
                let text = reply
                    .ok()
                    .and_then(|v| v.get("data").and_then(|d| d.as_str()).map(str::to_string))
                    .unwrap_or_default();
                hits.push(MemHit {
                    score,
                    record_id: rid,
                    text,
                });
            } else {
                i += 1;
            }
        }
        if pending.is_empty() {
            self.add_message(
                MessageRole::System,
                mem_hits_text(&MemHits { query, hits, total }),
            );
            return;
        }
        if !self.pipe_alive() {
            self.add_message(MessageRole::System, "记忆检索失败：事件管道不可用".to_string());
            return;
        }
        if self.clock_ms > deadline_ms {
            self.add_message(MessageRole::System, "记忆检索失败：检索超时".to_string());
            return;
        }
        self.mem_q = Some(MemStage::Gets {
            query,
            total,
            pending,
            hits,
            deadline_ms,
        });
    }
}

// ── /mem 检索跟随（0.1.20 批次五）──────────────────────────────────────

/// /mem 检索超时（检索 + 至多 MEM_HITS_MAX 次 mem.get 的整体预算）。
const MEM_TIMEOUT_MS: u64 = 8_000;

/// 工具轨迹面板翻页步长（行）。

/// /mem 检索在途状态：先取命中 id（mem.search），再逐条补正文（mem.get）。
pub(in crate::app) enum MemStage {
    Search {
        query: String,
        deadline_ms: u64,
    },
    Gets {
        query: String,
        total: u64,
        /// 未应答的 (query id, record_id, score)，保持命中顺序
        pending: Vec<(String, String, f64)>,
        hits: Vec<MemHit>,
        deadline_ms: u64,
    },
}

/// /mem 检索结果：query 原文 + 命中列表 + 检索声明的总数。
pub(in crate::app) struct MemHits {
    pub query: String,
    pub hits: Vec<MemHit>,
    pub total: u64,
}

/// /mem 检索单条命中（正文经 mem.get 跟随补齐）。
pub(in crate::app) struct MemHit {
    pub score: f64,
    pub record_id: String,
    pub text: String,
}

/// 运维命令在途状态：/daemons 多方法聚合或通用单方法调用（poll_ops 推进）。
pub(in crate::app) enum OpsStage {
    /// /daemons：待应答 (ns, 查询 id) + 已到结果（保持清单顺序）
    Daemons {
        pending: Vec<(String, String)>,
        results: Vec<(String, Result<serde_json::Value, String>)>,
    },
    /// 通用单方法调用（/rpc /agents /tools /models 等）
    Call,
}

/// 命中列表文本（对话区呈现）：总览 + 每命中「分数 · id · 正文首行」。
fn mem_hits_text(hits: &MemHits) -> String {
    if hits.hits.is_empty() {
        return format!(
            "记忆检索 “{}”：无命中（库内共 {} 条可查）。",
            hits.query, hits.total
        );
    }
    let mut out = format!("记忆检索 “{}”：{} 条命中", hits.query, hits.hits.len());
    if hits.total > hits.hits.len() as u64 {
        out.push_str(&format!(
            "（库内共 {} 条，展示前 {}）",
            hits.total,
            hits.hits.len()
        ));
    }
    out.push('\n');
    for (i, h) in hits.hits.iter().enumerate() {
        let id8: String = h.record_id.chars().take(8).collect();
        let head = one_line_clip(&h.text, MEM_HIT_CLIP_CHARS);
        if head.is_empty() {
            out.push_str(&format!(
                "  {}. {:.3}  {}  （正文未取到）\n",
                i + 1,
                h.score,
                id8
            ));
        } else {
            out.push_str(&format!("  {}. {:.3}  {}  {}\n", i + 1, h.score, id8, head));
        }
    }
    out.trim_end().to_string()
}

/// UTF-8 安全单行截断：折叠空白，超长加省略号。
fn one_line_clip(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let head: String = flat.chars().take(max_chars).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无命中的诚实空态：给 query 与库内总量，不合成条目。
    #[test]
    fn mem_hits_text_empty_reports_total() {
        let hits = MemHits {
            query: "天气".to_string(),
            hits: Vec::new(),
            total: 42,
        };
        let t = mem_hits_text(&hits);
        assert!(t.contains("无命中"));
        assert!(t.contains("42"));
    }

    /// 命中行格式：序号 + 分数三位小数 + id 前 8 位 + 正文首行。
    #[test]
    fn mem_hits_text_lists_score_id_head() {
        let hits = MemHits {
            query: "天气".to_string(),
            hits: vec![MemHit {
                score: 0.8234,
                record_id: "ab12cd34ef56".to_string(),
                text: "上海今天多云转晴\n26°C".to_string(),
            }],
            total: 1,
        };
        let t = mem_hits_text(&hits);
        assert!(t.contains("1 条命中"));
        assert!(t.contains("0.823"));
        assert!(t.contains("ab12cd34"));
        assert!(t.contains("上海今天多云转晴 26°C"));
    }

    /// 正文缺失的命中仍给分数与 id，标注「正文未取到」（诚实语义）。
    #[test]
    fn mem_hits_text_marks_missing_body() {
        let hits = MemHits {
            query: "x".to_string(),
            hits: vec![MemHit {
                score: 0.5,
                record_id: "rec9".to_string(),
                text: String::new(),
            }],
            total: 1,
        };
        assert!(mem_hits_text(&hits).contains("正文未取到"));
    }

    /// 单行截断：折叠换行、UTF-8 安全、超长加省略号。
    #[test]
    fn one_line_clip_folds_and_clips() {
        assert_eq!(one_line_clip("a\nb  c", 10), "a b c");
        let long = "字".repeat(12);
        let out = one_line_clip(&long, 8);
        assert!(out.chars().count() <= 9);
        assert!(out.ends_with('…'));
    }
}
