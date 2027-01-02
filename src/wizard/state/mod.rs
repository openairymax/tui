// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 向导状态机：步骤流转、编辑、预设联动、完成写回。字段语义全部来自
// `steps` 注册表。编辑态统一字节索引（0.1.8 根因修复保留：字节/字符混用
// 曾致 CJK 字段 Backspace panic），光标按可见位置计数（local 隐藏 API Key
// 后不再可停到隐藏行）。

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent};

use crate::models_cfg::{self, ModelRow, ThinkCfg};

use super::lang::Lang;
use super::persist::{self, API_KEY_ENV};
use super::presets::{self, PresetSource};
use super::steps::{
    choice_len, cycle_value, form_step, is_form_step, seed_value, FieldKey, FieldKind, StepSpec,
    LANG_CHOICES, TOTAL_STEPS,
};
use super::text::{next_char_boundary, prev_char_boundary};

/// 表单项：值 + 是否被用户手动编辑（预设自动填充不置位）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormField {
    pub value: String,
    pub touched: bool,
}

/// 向导完成结果（供 App 使用）
#[derive(Debug, Clone)]
pub struct WizardResult {
    /// true = 完成快速配置；false = 跳过先探索
    pub configured: bool,
    pub model: String,
    pub provider: String,
    pub api_key_set: bool,
    pub think_enabled: bool,
    /// 落盘失败原因（None 表示成功或用户主动跳过）；非空即 configured=false。
    pub error: Option<String>,
}

/// 首次启动向导状态
pub struct WizardState {
    pub active: bool,
    pub step: u8,
    pub result: Option<WizardResult>,

    pub(crate) choice_cursor: usize,
    pub(crate) effective_lang: Lang,
    pub(crate) form: Vec<FormField>,
    pub(crate) field_cursor: usize,
    pub(crate) editing: bool,
    pub(crate) edit_pos: usize,
    pub(crate) snapshots: BTreeMap<u8, Vec<FormField>>,
}

impl WizardState {
    /// 新建：模型尚未配置（model.yaml/secrets.env 判定，见 persist::is_first_run）
    /// 时自动激活；字段值进入步骤时现取
    pub fn new() -> Self {
        let active = persist::is_first_run();
        if active {
            log::info!("wizard: first run detected, auto-activating");
        }
        Self {
            active,
            step: 1,
            result: None,
            choice_cursor: 0,
            effective_lang: Lang::detect(),
            form: Vec::new(),
            field_cursor: 0,
            editing: false,
            edit_pos: 0,
            snapshots: BTreeMap::new(),
        }
    }

    /// 重新打开向导（/hiairy；即使已完成也允许）
    pub fn reopen(&mut self) {
        self.active = true;
        self.step = 1;
        self.result = None;
        self.choice_cursor = 0;
        self.effective_lang = Lang::detect();
        self.form.clear();
        self.field_cursor = 0;
        self.editing = false;
        self.edit_pos = 0;
        self.snapshots.clear();
        log::info!("wizard: reopened via /hiairy");
    }

    /// 处理按键；返回 true 表示向导已关闭（完成或跳过）
    pub fn handle_key(&mut self, key: &KeyEvent) -> bool {
        if !self.active {
            return false;
        }
        match key.code {
            KeyCode::Char(c) if self.editing => self.edit_char(c),
            KeyCode::Backspace if self.editing => self.edit_pop(),
            KeyCode::Left if self.editing => self.edit_move(-1),
            KeyCode::Right if self.editing => self.edit_move(1),
            KeyCode::Home if self.editing => self.edit_head(),
            KeyCode::End if self.editing => self.edit_tail(),
            KeyCode::Enter if self.editing => self.edit_done(),
            KeyCode::Up => self.move_cursor(-1),
            KeyCode::Down => self.move_cursor(1),
            KeyCode::Enter => return self.confirm(),
            KeyCode::Tab => self.cycle(),
            KeyCode::Char(c)
                if !self.editing && self.step <= 2 && c.is_ascii_digit() && c != '0' =>
            {
                let n = (c as u8 - b'0') as usize;
                if n <= choice_len(self.step) {
                    self.choice_cursor = n - 1;
                    return self.confirm();
                }
            }
            KeyCode::Esc => return self.on_esc(),
            _ => {}
        }
        false
    }

    /// 粘贴（bracketed paste）：编辑态插入当前字段（剥离换行）
    pub fn handle_paste(&mut self, text: &str) {
        if !self.active || !self.editing {
            return;
        }
        let Some(i) = self.cursor_index() else { return };
        let cleaned: String = text.chars().filter(|c| !matches!(c, '\n' | '\r')).collect();
        let pos = self.edit_pos.min(self.form[i].value.len());
        self.form[i].value.insert_str(pos, &cleaned);
        self.edit_pos = pos + cleaned.len();
        self.form[i].touched = true;
    }

    // ─────────── 编辑态 ───────────

    fn edit_char(&mut self, c: char) {
        let Some(i) = self.cursor_index() else { return };
        let pos = self.edit_pos.min(self.form[i].value.len());
        self.form[i].value.insert(pos, c);
        self.edit_pos = pos + c.len_utf8();
        self.form[i].touched = true;
    }

    fn edit_pop(&mut self) {
        let Some(i) = self.cursor_index() else { return };
        if self.edit_pos == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.form[i].value, self.edit_pos);
        self.form[i].value.remove(prev);
        self.edit_pos = prev;
        self.form[i].touched = true;
    }

    fn edit_move(&mut self, dir: i8) {
        let Some(i) = self.cursor_index() else {
            self.edit_pos = 0;
            return;
        };
        self.edit_pos = if dir < 0 {
            prev_char_boundary(&self.form[i].value, self.edit_pos)
        } else {
            next_char_boundary(&self.form[i].value, self.edit_pos)
        };
    }

    fn edit_head(&mut self) {
        self.edit_pos = 0;
    }

    fn edit_tail(&mut self) {
        if let Some(i) = self.cursor_index() {
            self.edit_pos = self.form[i].value.len();
        }
    }

    /// 结束编辑：提供商字段应用预设，光标下移（封顶动作按钮位）
    fn edit_done(&mut self) {
        self.editing = false;
        self.edit_pos = 0;
        let Some(i) = self.cursor_index() else { return };
        if matches!(self.kind_at(i), Some(FieldKind::Provider)) {
            self.preset_fill(true);
        }
        self.field_cursor = (self.field_cursor + 1).min(self.vis_len());
    }

    // ─────────── 光标与步骤 ───────────

    fn spec(&self) -> Option<&'static StepSpec> {
        form_step(self.step)
    }

    /// 可见字段下标（local 隐藏 API Key；选项步空）
    fn visible(&self) -> Vec<usize> {
        match self.spec() {
            Some(s) => s.visible(self.mode_local()),
            None => Vec::new(),
        }
    }

    fn vis_len(&self) -> usize {
        self.visible().len()
    }

    /// 光标所在字段下标（动作按钮位 = None）
    fn cursor_index(&self) -> Option<usize> {
        self.visible().get(self.field_cursor).copied()
    }

    fn key_idx(&self, key: FieldKey) -> Option<usize> {
        let i = self.spec()?.field_idx(key)?;
        if i < self.form.len() {
            Some(i)
        } else {
            None
        }
    }

    fn kind_at(&self, idx: usize) -> Option<FieldKind> {
        Some(self.spec()?.fields.get(idx)?.kind)
    }

    /// 当前步字段 trim 值（不在当前步 → 空串）
    fn trim_of(&self, key: FieldKey) -> String {
        self.key_idx(key)
            .map(|i| self.form[i].value.trim().to_string())
            .unwrap_or_default()
    }

    /// 步骤 3 连接方式是否 local（视图/字段显隐）
    pub(crate) fn mode_local(&self) -> bool {
        self.trim_of(FieldKey::Mode) == "local"
    }

    /// 步骤 3 已选模型 ID（思考角色无 default_model 时回落）
    fn model_hint(&self) -> String {
        let spec = match form_step(3) {
            Some(s) => s,
            None => return String::new(),
        };
        let idx = match spec.field_idx(FieldKey::ModelId) {
            Some(i) => i,
            None => return String::new(),
        };
        let src = if self.step == 3 {
            Some(&self.form)
        } else {
            self.snapshots.get(&3)
        };
        match src.and_then(|v| v.get(idx)) {
            Some(f) if !f.value.trim().is_empty() => f.value.trim().to_string(),
            _ => String::new(),
        }
    }

    /// 移动光标：表单步 0..=vis_len（末位=动作）；选项步 0..=choice_len-1
    fn move_cursor(&mut self, delta: i8) {
        if let Some(spec) = self.spec() {
            if self.editing {
                return;
            }
            let max = spec.visible(self.mode_local()).len();
            self.field_cursor = if delta < 0 {
                self.field_cursor.saturating_sub(1)
            } else {
                (self.field_cursor + 1).min(max)
            };
            return;
        }
        let max = choice_len(self.step).saturating_sub(1);
        self.choice_cursor = if delta < 0 {
            self.choice_cursor.saturating_sub(1)
        } else {
            (self.choice_cursor + 1).min(max)
        };
    }

    /// Esc：表单步编辑态→退出；否则快照回上一步；选项步→跳过向导（不持久化）
    fn on_esc(&mut self) -> bool {
        if is_form_step(self.step) {
            if self.editing {
                self.editing = false;
                self.edit_pos = 0;
            } else {
                self.leave_step();
                self.step -= 1;
                if is_form_step(self.step) {
                    self.enter_form();
                } else {
                    self.choice_cursor = 0;
                }
            }
            return false;
        }
        log::info!("wizard: skipped via Esc");
        self.active = false;
        true
    }
}

mod ops;
