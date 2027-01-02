// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use super::*;

impl WizardState {
    /// Enter 确认：步骤 1 定语言 / 步骤 2 分流 / 表单步走字段-动作分派
    pub(super) fn confirm(&mut self) -> bool {
        match self.step {
            1 => {
                let lang = LANG_CHOICES
                    .get(self.choice_cursor.min(LANG_CHOICES.len() - 1))
                    .copied()
                    .unwrap_or(Lang::Auto)
                    .resolve();
                self.effective_lang = lang;
                log::info!("wizard: step1 confirmed, lang={:?}", lang);
                self.step = 2;
                self.choice_cursor = 0;
                false
            }
            2 => {
                if self.choice_cursor == 0 {
                    self.step = 3;
                    self.enter_form();
                    false
                } else {
                    self.finish(false)
                }
            }
            _ => self.form_confirm(),
        }
    }

    pub(super) fn form_confirm(&mut self) -> bool {
        if let Some(i) = self.cursor_index() {
            if self.kind_at(i).is_some_and(|k| k.editable()) {
                self.editing = true;
                self.edit_pos = self.form[i].value.len();
                self.form[i].touched = true;
            } else {
                self.cycle();
            }
            return false;
        }
        self.advance()
    }

    pub(super) fn advance(&mut self) -> bool {
        self.leave_step();
        if self.step < TOTAL_STEPS {
            self.step += 1;
            self.enter_form();
            false
        } else {
            self.finish(true)
        }
    }

    /// 进入表单步骤：优先恢复快照（保留 touched），否则按注册表播种
    pub(super) fn enter_form(&mut self) {
        self.field_cursor = 0;
        self.editing = false;
        self.edit_pos = 0;
        let Some(spec) = self.spec() else { return };
        if let Some(snap) = self.snapshots.get(&self.step) {
            if snap.len() == spec.fields.len() {
                self.form = snap.clone();
                return;
            }
        }
        let m = models_cfg::read_model_yaml();
        let hint = self.model_hint();
        self.form = spec
            .fields
            .iter()
            .map(|f| FormField {
                value: seed_value(f.key, &m, &hint),
                touched: false,
            })
            .collect();
    }

    /// 离开表单步骤：strict 校验 + 空白预设补全 + 快照（0.1.8：下一步与
    /// Esc 返回两条路径统一，往返不丢编辑；空白补全修复直通 finish 空行）
    pub(super) fn leave_step(&mut self) {
        self.normalize();
        self.preset_fill(false);
        if !self.form.is_empty() {
            let snap = self.form.clone();
            self.snapshots.insert(self.step, snap);
        }
    }

    /// strict 选项字段收敛到候选集（防外部 yaml 脏值写回）
    pub(super) fn normalize(&mut self) {
        let Some(spec) = self.spec() else { return };
        for (i, f) in spec.fields.iter().enumerate().take(self.form.len()) {
            // 旧版向导写出的 openai/anthropic 是 daemon 不认识的格式名
            // （adapter 只匹配 chat/messages/local，未知值静默回落 chat），
            // 回填与提交前统一迁移到合法枚举。
            if f.key == FieldKey::ApiFormat {
                let mapped = match self.form[i].value.trim() {
                    "openai" => Some("chat"),
                    "anthropic" => Some("messages"),
                    _ => None,
                };
                if let Some(v) = mapped {
                    self.form[i].value = v.to_string();
                }
            }
            if let FieldKind::Options { opts, strict: true } = f.kind {
                let cur = self.form[i].value.trim().to_string();
                if !opts.contains(&cur.as_str()) {
                    self.form[i].value = opts[0].to_string();
                }
            }
        }
    }

    // ─────────── 循环与预设 ───────────

    /// Tab / 非编辑字段 Enter 的循环（cycle 不置 touched，防预设回填）
    pub(super) fn cycle(&mut self) {
        if self.editing {
            return;
        }
        let Some(i) = self.cursor_index() else { return };
        match self.kind_at(i) {
            Some(FieldKind::Options { opts, strict }) => {
                self.form[i].value = cycle_value(&self.form[i].value, opts, strict);
            }
            Some(FieldKind::Provider) => self.cycle_provider(),
            Some(FieldKind::PresetModels) => self.cycle_model(i),
            _ => {}
        }
    }

    pub(super) fn cycle_provider(&mut self) {
        let Some(i) = self.key_idx(FieldKey::Provider) else {
            return;
        };
        let next = match presets::preset_index(&self.form[i].value) {
            Some(p) => presets::PRESETS[(p + 1) % presets::PRESETS.len()].id,
            None => presets::PRESETS[0].id,
        };
        self.form[i].value = next.to_string();
        self.preset_fill(true);
    }

    /// 模型 ID 在当前提供商候选内循环（未命中候选保留）
    pub(super) fn cycle_model(&mut self, idx: usize) {
        let models = self.provider_preset().models;
        let cur = self.form[idx].value.trim().to_string();
        if let Some(pos) = models.iter().position(|m| *m == cur.as_str()) {
            self.form[idx].value = models[(pos + 1) % models.len()].to_string();
        } else if cur.is_empty() {
            self.form[idx].value = models[0].to_string();
        }
    }

    pub(super) fn provider_preset(&self) -> &'static presets::Preset {
        match self.key_idx(FieldKey::Provider) {
            Some(i) => presets::preset_by(&self.form[i].value),
            None => presets::preset_by(""),
        }
    }

    /// 按当前提供商预设回填字段。follow=true（Tab/编辑结束）：mode/format
    /// 恒覆盖、其余 !touched；follow=false（离步）：仅填空白不冲已选值
    pub(super) fn preset_fill(&mut self, follow: bool) {
        let Some(spec) = self.spec() else { return };
        let p = self.provider_preset();
        for (i, f) in spec.fields.iter().enumerate() {
            let Some(src) = f.preset else { continue };
            if i >= self.form.len() {
                continue;
            }
            let v = presets::preset_text(p, src).to_string();
            if follow {
                if src == PresetSource::Mode
                    || src == PresetSource::ApiFormat
                    || !self.form[i].touched
                {
                    self.form[i].value = v;
                }
            } else if self.form[i].value.trim().is_empty() {
                self.form[i].value = v;
            }
        }
    }

    // ─────────── 取值与完成 ───────────

    /// 完成取值：已进入步骤（当前 form/快照）原样 trim（允许留空）；
    /// 未进入步骤 → model.yaml 现值 → 注册表默认
    pub(super) fn value_of(&self, step: u8, key: FieldKey) -> String {
        let spec = match form_step(step) {
            Some(s) => s,
            None => return String::new(),
        };
        let idx = match spec.field_idx(key) {
            Some(i) => i,
            None => return String::new(),
        };
        let src = if step == self.step {
            Some(&self.form)
        } else {
            self.snapshots.get(&step)
        };
        match src.and_then(|v| v.get(idx)) {
            Some(field) => field.value.trim().to_string(),
            None => seed_value(key, &models_cfg::read_model_yaml(), &self.model_hint()),
        }
    }

    /// 完成向导：跳过（不落任何配置，下次入场仍会引导）或快速配置（写回
    /// 统一配置面 secrets.env + model.yaml，llm_d/think_d 热加载）。
    pub(super) fn finish(&mut self, configured: bool) -> bool {
        self.normalize();
        let lang_code = self.effective_lang.code().to_string();
        if configured {
            let provider = self.value_of(3, FieldKey::Provider);
            let mut name = self.value_of(3, FieldKey::Name);
            let mode = self.value_of(3, FieldKey::Mode);
            let api_format = self.value_of(3, FieldKey::ApiFormat);
            let base_url = self.value_of(3, FieldKey::BaseUrl);
            let model_id = self.value_of(3, FieldKey::ModelId);
            let api_key = self.value_of(3, FieldKey::ApiKey);
            let context_window = self.value_of(4, FieldKey::CtxWindow);
            let max_output = self.value_of(4, FieldKey::MaxOutput);
            let tool_rounds = self.value_of(4, FieldKey::ToolRounds);
            let vision = self.value_of(4, FieldKey::Vision);
            let thinking = self.value_of(4, FieldKey::Thinking);
            let think_enabled = self.value_of(5, FieldKey::ThinkEnabled) == "true";
            let slow_model = self.value_of(5, FieldKey::SlowModel);
            let fast_model = self.value_of(5, FieldKey::FastModel);
            let prof_model = self.value_of(5, FieldKey::ProfModel);
            if name.is_empty() {
                name = model_id.clone();
            }
            let api_key_env = if mode == "local" {
                String::new()
            } else {
                API_KEY_ENV.to_string()
            };
            // Anthropic Messages 协议强制要求 anthropic-version；模型行没有
            // 单独表单字段，按接口格式注入默认值，避免配置完成却必然 400。
            let extra_headers = if api_format == "messages" {
                "anthropic-version: 2023-06-01".to_string()
            } else {
                String::new()
            };
            let mut error: Option<String> = None;
            let need_key = !api_key_env.is_empty();
            let api_key_set = need_key
                && !api_key.is_empty()
                && persist::write_secret(&api_key_env, &api_key);
            if need_key && !api_key.is_empty() && !api_key_set {
                error = Some("API Key 写入 secrets.env 失败（检查 AIRY_HOME 权限）".to_string());
            }
            let row = ModelRow {
                name,
                mode,
                api_format,
                base_url,
                model_id: model_id.clone(),
                api_key_env,
                extra_headers,
                context_window,
                max_output,
                tool_rounds,
                vision,
                thinking,
            };
            let think = ThinkCfg {
                enabled: Some(think_enabled),
                slow_model,
                fast_model,
                prof_model,
                timeout_ms: String::new(),
            };
            if let Err(e) = models_cfg::patch_model_yaml(0, &row, &think) {
                log::warn!("wizard: model.yaml 写回失败: {}", e);
                error = Some(format!("model.yaml 写回失败：{}", e));
            }
            let ok = error.is_none();
            self.result = Some(WizardResult {
                configured: ok,
                model: if ok { model_id } else { String::new() },
                provider,
                api_key_set,
                think_enabled,
                error,
            });
            log::info!(
                "wizard: finished (lang={}, configured=true, api_key_set={}, think={})",
                lang_code,
                api_key_set,
                think_enabled
            );
        } else {
            self.result = Some(WizardResult {
                configured: false,
                model: String::new(),
                provider: String::new(),
                api_key_set: false,
                think_enabled: false,
                error: None,
            });
            log::info!("wizard: finished (lang={}, configured=false)", lang_code);
        }
        self.active = false;
        true
    }
}
