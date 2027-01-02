// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 斜杠命令：/model /key /status /skills /chain /daemons /ops /rpc 的解析与执行。

use super::*;

impl App {
    /// /model 命令：查看（无参数）或设置（/model <模型名>）当前模型。
    ///
    /// 模型名写回统一配置权威源 $AIRY_HOME/config/model.yaml 的 default_model，
    /// 后续 agent.run 请求携带 model 字段；为空时由 gateway/llm_d 依次回落默认。
    pub(super) fn cmd_model(&mut self, input: &str) {
        let arg = input[6..].trim();
        if arg.is_empty() {
            let cur = if self.model.is_empty() {
                "（默认，由网关 / llm_d 自动回落）".to_string()
            } else {
                self.model.clone()
            };
            self.add_message(MessageRole::System, format!("当前模型：{}", cur));
            self.add_message(
                MessageRole::System,
                "设置模型：/model <模型名>（写回 $AIRY_HOME/config/model.yaml 的 default_model）"
                    .to_string(),
            );
            self.add_message(
                MessageRole::System,
                format!("默认配置：{}", self.config_file),
            );
            return;
        }
        self.model = arg.to_string();
        persist_model(&self.model);
        self.add_log("INFO", format!("模型切换为 {}", self.model));
        self.add_message(
            MessageRole::System,
            format!("模型已设置为：{}（已写回 model.yaml）", self.model),
        );
        self.toast(format!("模型已切换：{}", self.model));
    }

    /// /set-key 命令：便捷写入 $AIRY_HOME/config/secrets.env 中的模型 API Key
    /// （F2 配置面板 API Key 配置节的编辑入口；llm_d 热加载，无需重启）。
    ///
    ///   /set-key                         → 列出已知 Key 与用法
    ///   /set-key DEEPSEEK_API_KEY sk-…  → 写入（原位替换 / 追加，chmod 600）
    pub(super) fn cmd_set_key(&mut self, input: &str) {
        let rest = input.trim_start_matches("/set-key").trim();
        // 无参数：提示用法与已知 Key 清单
        if rest.is_empty() {
            let known: Vec<&str> = crate::secrets::KNOWN_KEYS.iter().map(|(k, _)| *k).collect();
            self.add_message(
                MessageRole::System,
                format!("用法：/set-key <KEY> <VALUE>（写入 $AIRY_HOME/config/secrets.env，chmod 600）\n已知 Key：{}", known.join(" / ")),
            );
            return;
        }
        let (key, value) = match rest.split_once(char::is_whitespace) {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (rest.trim(), ""),
        };
        if !crate::secrets::valid_key_name(key) {
            self.add_message(
                MessageRole::System,
                format!("Key 名非法：{}（应为大写下划线，如 DEEPSEEK_API_KEY）", key),
            );
            return;
        }
        if value.is_empty() {
            self.add_message(
                MessageRole::System,
                format!("用法：/set-key {} <VALUE>（值不能为空）", key),
            );
            return;
        }
        match crate::secrets::set_key(key, value) {
            Ok(()) => {
                self.add_log("INFO", format!("API Key {} 已写入 secrets.env", key));
                self.add_message(
                    MessageRole::System,
                    format!(
                        "API Key {} 已写入 {}（{}）",
                        key,
                        crate::secrets::secrets_path().display(),
                        crate::secrets::mask(value)
                    ),
                );
                self.toast(format!("API Key 已写入：{}", key));
            }
            Err(e) => {
                self.add_log("ERROR", format!("写入 secrets.env 失败：{}", e));
                self.add_message(MessageRole::System, format!("写入 secrets.env 失败：{}", e));
            }
        }
    }

    /// /status 命令：展示运行时状态总览（连接/版本/模型/用量/记忆/技能）。
    pub(super) fn cmd_status(&mut self) {
        let conn = if self.connected { "ONLINE" } else { "OFFLINE" };
        let model = if self.model.is_empty() {
            "默认（网关 / llm_d 自动回落）".to_string()
        } else {
            self.model.clone()
        };
        let phase = self.flow_phase.label();
        let text = format!(
            "运行时状态\n  \
             连接: {}  v{}\n  \
             模型: {}\n  \
             阶段: {} · 回合: {} · Token: {} · 成本: ${:.4} · 耗时: {}\n  \
             记忆: {} 条 · 技能: {} 条\n  \
             配置: {}",
            conn,
            self.gateway_version.as_deref().unwrap_or("unknown"),
            model,
            phase,
            self.turn,
            self.tok_text(),
            self.cost,
            self.elapsed_time(),
            self.memory.len(),
            self.skills.len(),
            self.config_file
        );
        self.add_message(MessageRole::System, text);
        self.add_log("INFO", "状态查询（/status）".to_string());
    }

    /// /theme 命令：查看（无参数）或切换（/theme dark|light|contrast）主题。
    ///
    /// 切换即时生效（渲染取色每次读当前档位，不重建终端、不打断输入）；
    /// 只影响本进程，重启后回到 AIRY_TUI_THEME / 探测结论——持久偏好
    /// 仍由 AIRY_TUI_THEME 表达，避免 TUI 另造一份配置权威。
    pub(super) fn cmd_theme(&mut self, input: &str) {
        use crate::style::ThemeMode;
        let arg = input
            .trim_start_matches("/theme")
            .trim()
            .to_ascii_lowercase();
        let current = ThemeMode::current();
        if arg.is_empty() {
            let name = match current {
                ThemeMode::Dark => "dark（暖石）",
                ThemeMode::Light => "light（羊皮纸）",
                ThemeMode::Contrast => "contrast（高对比）",
            };
            self.add_message(
                MessageRole::System,
                format!(
                    "当前主题：{}\n切换：/theme <dark|light|contrast>（仅本进程；持久偏好用 AIRY_TUI_THEME）",
                    name
                ),
            );
            return;
        }
        let mode = match arg.as_str() {
            "dark" | "深色" => ThemeMode::Dark,
            "light" | "浅色" => ThemeMode::Light,
            "contrast" | "high" | "hc" | "high-contrast" | "高对比" => ThemeMode::Contrast,
            _ => {
                self.add_message(
                    MessageRole::System,
                    format!("未知主题：{}（可选 dark / light / contrast）", arg),
                );
                return;
            }
        };
        mode.set();
        self.add_log("INFO", format!("主题切换为 {:?}（/theme）", mode));
        self.add_message(
            MessageRole::System,
            format!("主题已切换：{:?}（仅本进程；持久偏好用 AIRY_TUI_THEME）", mode),
        );
        self.toast(format!("主题已切换：{:?}", mode));
    }

    /// /skills 命令：列出共享技能库（任务成功后自动沉淀的可复用技能）。
    pub(super) fn cmd_skills(&mut self) {
        let list = self.skills.list();
        if list.is_empty() {
            self.add_message(
                MessageRole::System,
                "共享技能库为空：任务完成后经验会自动沉淀为可复用技能\
                 （经网关 mem.* 与 CLI 共享同一存储）。"
                    .to_string(),
            );
            return;
        }
        let mut text = format!("共享技能库（{} 条，经网关 mem.* 与 CLI 共享）", list.len());
        for s in list.iter().take(12) {
            text.push_str(&format!(
                "\n  ✓ {}（{} · 复用 {} 次）：{}",
                s.name, s.category, s.success_count, s.summary
            ));
        }
        if list.len() > 12 {
            text.push_str(&format!("\n  … 另有 {} 条", list.len() - 12));
        }
        self.add_message(MessageRole::System, text);
    }

    /// /chain 命令：无参数列出 hall_store 任务（最新在前）；带 task_id 回放该任务
    /// 全部类别事件（按 gseq 因果序 = 决策链）。
    ///
    /// 读经观察面 query 帧下发（hall.tasks / hall.replay），应答由 poll_chain
    /// 摘取后渲染进对话区——命令本身不再持有网关客户端。
    pub(super) fn cmd_chain(&mut self, input: &str) {
        let arg = input[6..].trim().to_string();
        if self.chain_pending.is_some() {
            self.add_message(MessageRole::System, "决策链查询进行中，请稍候…".to_string());
            return;
        }
        self.chain_task = arg.clone();
        let list = arg.is_empty();
        let sent = if list {
            self.add_message(MessageRole::System, "正在读取任务列表…".to_string());
            self.send_query("chain.tasks", "hall.tasks", &serde_json::json!({}))
        } else {
            self.add_message(
                MessageRole::System,
                format!("正在回放决策链（task_id={}）…", arg),
            );
            self.send_query(
                "chain.replay",
                "hall.replay",
                &serde_json::json!({ "task_id": arg }),
            )
        };
        match sent {
            Ok(()) => self.chain_pending = Some(list),
            Err(e) => self.add_message(MessageRole::System, format!("决策链查询下发失败：{}", e)),
        }
    }

    /// /daemons：14 个 daemon 命名空间经 health_check 聚合在线状态
    /// （0.1.9 M4 整编口径，清单见 OPS_DAEMON_NS；gateway_d 自身以
    /// 连接状态呈现）。
    ///
    /// 每域一条查询帧（`ops.daemon.{i}`），应答由 poll_ops 汇总渲染。
    pub(super) fn cmd_daemons(&mut self) {
        if self.ops_q.is_some() {
            self.add_message(MessageRole::System, "运维命令执行中，请稍候…".to_string());
            return;
        }
        self.ops_label = "daemons".to_string();
        self.add_message(MessageRole::System, "正在检查 daemon 在线状态…".to_string());
        let mut pending = Vec::new();
        for (i, ns) in OPS_DAEMON_NS.iter().enumerate() {
            let id = format!("ops.daemon.{i}");
            let method = format!("{ns}.health_check");
            if let Err(e) = self.send_query(&id, &method, &serde_json::json!({})) {
                self.add_message(MessageRole::System, format!("daemon 检查下发失败：{}", e));
                return;
            }
            pending.push((ns.to_string(), id));
        }
        self.ops_q = Some(OpsStage::Daemons {
            pending,
            results: Vec::new(),
        });
    }

    /// 通用运维方法调用（/agents /tools /models /mem /rpc 共用）。
    pub(super) fn cmd_ops_call(&mut self, method: &str, params: serde_json::Value) {
        if self.ops_q.is_some() {
            self.add_message(MessageRole::System, "运维命令执行中，请稍候…".to_string());
            return;
        }
        self.ops_label = method.to_string();
        self.add_message(MessageRole::System, format!("正在调用 {} …", method));
        match self.send_query("ops.call", method, &params) {
            Ok(()) => self.ops_q = Some(OpsStage::Call),
            Err(e) => self.add_message(MessageRole::System, format!("{} 下发失败：{}", method, e)),
        }
    }

    /// /rpc <ns>.<method> [json]：通用 JSON-RPC 直调（对齐 C CLI /rpc）。
    pub(super) fn cmd_rpc(&mut self, input: &str) {
        let rest = input[5..].trim().to_string();
        if rest.is_empty() {
            self.add_message(
                MessageRole::System,
                "用法：/rpc <ns>.<method> [json]（如 /rpc tool.list_tools）".to_string(),
            );
            return;
        }
        let (method, params) = match rest.split_once(char::is_whitespace) {
            Some((m, p)) => (m.trim().to_string(), p.trim().to_string()),
            None => (rest.clone(), String::new()),
        };
        if method.is_empty() || !method.contains('.') {
            self.add_message(
                MessageRole::System,
                format!("方法格式应为 <ns>.<method>，收到：{}", method),
            );
            return;
        }
        let params_val = if params.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&params).unwrap_or_else(|_| serde_json::json!({ "raw": params }))
        };
        self.cmd_ops_call(&method, params_val);
    }

    /// /trace：打开工具轨迹面板（0.1.20 批次五）。对话区克制展示策略
    /// 不变，全量明细（动作名 / 成败 / 参数 / 结果首行）只在面板按需查看。
    pub fn open_trace(&mut self) {
        self.active_panel = ActivePanel::Trace;
        self.trace_scroll = 0;
    }

    /// 工具轨迹面板滚动（↑ ↓ / PgUp PgDn，Esc 返回对话区）。
    pub fn trace_up(&mut self) {
        self.trace_scroll = self.trace_scroll.saturating_sub(1);
    }

    pub fn trace_down(&mut self) {
        self.trace_scroll = self.trace_scroll.saturating_add(1);
    }

    pub fn trace_pgup(&mut self) {
        self.trace_scroll = self.trace_scroll.saturating_sub(TRACE_PAGE);
    }

    pub fn trace_pgdn(&mut self) {
        self.trace_scroll = self.trace_scroll.saturating_add(TRACE_PAGE);
    }
}

/// 工具轨迹面板翻页步长（行）。
const TRACE_PAGE: usize = 10;

mod mem;
pub(super) use mem::{MemStage, OpsStage};
