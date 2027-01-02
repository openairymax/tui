// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::model::*;
use super::parse::model_yaml_path;
use super::text::{split_kv, unquote, yaml_scalar};

pub fn patch_model_yaml(idx: usize, row: &ModelRow, think: &ThinkCfg) -> Result<(), String> {
    let path = model_yaml_path();
    let original = std::fs::read_to_string(&path).unwrap_or_default();
    let patched = if original.is_empty() {
        build_minimal_yaml(row, think)
    } else {
        patch_lines(&original, idx, row, think)
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {}", e))?;
    }
    std::fs::write(&path, patched).map_err(|e| format!("写入 model.yaml 失败: {}", e))
}

/// 就地更新 model.yaml 顶层 `default_model:`（/model 切换当前对话模型）。
///
/// 保留文件其余内容与注释，仅改一行：无该键时插入到 `think:` 段之前
/// （无 think 段则追加到文件末尾），YAML 顶层键解析不受影响。文件缺失时
/// 生成仅含 default_model 的最小文件。
pub fn set_default_model(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("模型名不能为空".to_string());
    }
    let path = model_yaml_path();
    let original = std::fs::read_to_string(&path).unwrap_or_default();
    let patched = patch_default_model(&original, name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {}", e))?;
    }
    std::fs::write(&path, patched).map_err(|e| format!("写入 model.yaml 失败: {}", e))
}

/// 行级替换/插入顶层 `default_model:`（见 `set_default_model`）。
pub(super) fn patch_default_model(original: &str, name: &str) -> String {
    let mut lines: Vec<String> = if original.is_empty() {
        vec!["# AgentRT 大语言模型配置（default_model 由 TUI /model 维护）".to_string()]
    } else {
        original.lines().map(|l| l.to_string()).collect()
    };
    let mut replaced = false;
    let mut insert_at: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        let trimmed = l.trim_start();
        if l.len() != trimmed.len() {
            continue; // 仅顶层键（无缩进）
        }
        match split_kv(trimmed) {
            Some(("default_model", _)) => {
                lines[i] = format!("default_model: {}", yaml_scalar(name));
                replaced = true;
                break;
            }
            Some(("think", _)) if insert_at.is_none() => insert_at = Some(i),
            _ => {}
        }
    }
    if !replaced {
        match insert_at {
            Some(i) => lines.insert(i, format!("default_model: {}", yaml_scalar(name))),
            None => lines.push(format!("default_model: {}", yaml_scalar(name))),
        }
    }
    lines.join("\n") + "\n"
}

/// 行级 patch：替换/补插 models[idx] 字段与 think 段，保留其余内容。
pub(super) fn patch_lines(original: &str, idx: usize, row: &ModelRow, think: &ThinkCfg) -> String {
    let lines: Vec<&str> = original.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());

    // 扫描模型项块范围：第 idx 个 `  - name:` 起，至下一 `  - ` / 顶层键止
    let mut item_starts: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let trimmed = l.trim_start();
        if trimmed.starts_with("- name:") && l.len() - trimmed.len() == 2 {
            item_starts.push(i);
        }
    }

    if idx < item_starts.len() {
        let start = item_starts[idx];
        // 块结束边界：下一个模型项或下一个顶层键行。不能直接用
        // lines.len()：最后一个模型块会吞掉 default_model/slots/think
        // 等顶层键，再在块尾补字段造成顶层键缩进错位与重复段。
        let mut end = lines.len();
        for (i, l) in lines.iter().enumerate().skip(start + 1) {
            let trimmed = l.trim_start();
            let indent = l.len() - trimmed.len();
            if trimmed.is_empty() {
                continue;
            }
            if indent == 0 || (indent == 2 && trimmed.starts_with("- ")) {
                end = i;
                break;
            }
        }
        // 目标块之前的内容原样保留（文件头注释 / 其他顶层键）
        for l in &lines[..start] {
            out.push(l.to_string());
        }
        // 替换模型块：重写 name 行，逐行替换字段，末尾补缺失字段
        let mut block: Vec<String> = Vec::new();
        for (i, l) in lines[start..end].iter().enumerate() {
            let trimmed = l.trim_start();
            let indent = l.len() - trimmed.len();
            if i == 0 {
                block.push(format!("  - name: {}", yaml_scalar(&row.name)));
                continue;
            }
            if indent >= 4 {
                if let Some((k, _)) = split_kv(trimmed) {
                    if let Some(v) = row_value(k, row) {
                        block.push(format!("    {}: {}", k, yaml_scalar(v)));
                        continue;
                    }
                }
            }
            // 非目标键行（注释/未知键）原样保留
            block.push(l.to_string());
        }
        // 补插模型块缺失字段
        let existing: Vec<String> = block
            .iter()
            .filter_map(|l| split_kv(l.trim_start()).map(|(k, _)| k.to_string()))
            .collect();
        for (k, v) in row_pairs(row) {
            if !existing.contains(&k.to_string()) {
                block.push(format!("    {}: {}", k, yaml_scalar(&v)));
            }
        }
        out.extend(block);
        // 旧 model_id：default_model 指向旧值时同步改写（保持默认模型跟随第一行）
        let old_model_id = lines[start..end]
            .iter()
            .filter_map(|l| split_kv(l.trim_start()))
            .find(|(k, _)| *k == "model_id")
            .map(|(_, v)| unquote(v.trim()).to_string());
        let mut i = end;
        // 之后的内容照抄，直到 slots/think 段（两段统一重写，避免重复键）
        while i < lines.len() {
            let l = lines[i];
            let trimmed = l.trim_start();
            let top = l.len() - trimmed.len() == 0;
            if top && (trimmed == "think:" || trimmed == "slots:") {
                break;
            }
            // default_model 指向被替换的旧 model_id → 跟随新 model_id
            if let (Some(old), Some((k, v))) = (old_model_id.as_deref(), split_kv(trimmed)) {
                if k == "default_model" && unquote(v.trim()) == old {
                    out.push(format!("default_model: {}", yaml_scalar(&row.model_id)));
                    i += 1;
                    continue;
                }
            }
            out.push(l.to_string());
            i += 1;
        }
        // 写 slots + think 段（追加或替换）
        write_tail_sections(&mut out, think, &lines[i..]);
        return out.join("\n") + "\n";
    }

    // models 表为空/索引越界：末尾追加模型行（补全 think 段后）
    for (i, l) in lines.iter().enumerate() {
        let trimmed = l.trim_start();
        let top = l.len() - trimmed.len() == 0;
        if top && (trimmed == "think:" || trimmed == "slots:") {
            let mut head = out.clone();
            append_model_block(&mut head, row);
            write_tail_sections(&mut head, think, &lines[i..]);
            return head.join("\n") + "\n";
        }
        out.push(l.to_string());
    }
    append_model_block(&mut out, row);
    write_tail_sections(&mut out, think, &[]);
    out.join("\n") + "\n"
}

/// 追加一个完整模型块（文件末尾 / models 表缺失场景）。
fn append_model_block(out: &mut Vec<String>, row: &ModelRow) {
    // 文件已存在顶层 `models:`（但目标索引越界）时不重复头键，仅补行
    let has_header = out.iter().any(|l| l.trim_start() == "models:");
    if !has_header {
        out.push("models:".to_string());
    }
    out.push(format!("  - name: {}", yaml_scalar(&row.name)));
    for (k, v) in row_pairs(row) {
        out.push(format!("    {}: {}", k, yaml_scalar(&v)));
    }
}

/// 写 slots + think 段：槽位统一落 `slots:`（C-19 单一事实源），
/// `think:` 只留 enabled/timeout_ms；两段已知键一律重写，未知行保留。
fn write_tail_sections(out: &mut Vec<String>, think: &ThinkCfg, rest: &[&str]) {
    out.push("".to_string());
    out.push("slots:".to_string());
    if !think.slow_model.is_empty() {
        out.push(format!("  t2: {}", yaml_scalar(&think.slow_model)));
    }
    if !think.fast_model.is_empty() {
        out.push(format!("  t1f: {}", yaml_scalar(&think.fast_model)));
    }
    if !think.prof_model.is_empty() {
        out.push(format!("  t1p: {}", yaml_scalar(&think.prof_model)));
    }
    out.push("".to_string());
    out.push("think:".to_string());
    if let Some(en) = think.enabled {
        out.push(format!("  enabled: {}", en));
    }
    if !think.timeout_ms.is_empty() {
        out.push(format!("  timeout_ms: {}", think.timeout_ms));
    }
    // rest（原 slots/think 段起始）：跳过两段头行，保留未知键行
    let known = [
        "t2",
        "t1f",
        "t1p",
        "enabled",
        "think2_slow_model",
        "think1_fast_model",
        "think1_prof_model",
        "timeout_ms",
    ];
    for l in rest.iter() {
        let trimmed = l.trim_start();
        let top = l.len() - trimmed.len() == 0;
        if top && (trimmed == "think:" || trimmed == "slots:") {
            continue;
        }
        if let Some((k, _)) = split_kv(trimmed) {
            if known.contains(&k) {
                continue;
            }
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            out.push(l.to_string());
        }
    }
}

/// 模型行全部键值对（基础 + 高级非空项）。
fn row_pairs(row: &ModelRow) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = Vec::new();
    for (k, val) in row.base_pairs() {
        if !val.is_empty() {
            v.push((k, val.to_string()));
        }
    }
    for (k, val) in row.advanced_pairs() {
        v.push((k, val.to_string()));
    }
    v
}

/// 某键在模型行中的写入值（None = 该键不在写入范围）。
fn row_value<'a>(k: &str, row: &'a ModelRow) -> Option<&'a str> {
    for (rk, rv) in row.base_pairs().iter().chain(row.advanced_pairs().iter()) {
        if *rk == k {
            return Some(rv);
        }
    }
    None
}

/// 文件缺失时生成最小 v2 model.yaml（models 表 + default_model + think 段）。
pub(super) fn build_minimal_yaml(row: &ModelRow, think: &ThinkCfg) -> String {
    let mut s = String::new();
    s.push_str("# AgentRT 大语言模型配置（由 TUI 向导生成）\n");
    s.push_str("models:\n");
    // name 单独成行一次（此前在循环内重复写 `- name:`，生成 N 个碎片
    // 模型项，read_model_yaml 取 rows.first() 读到空 context_window，
    // 向导高级选项配置静默丢失——0.1.8 修复）
    s.push_str(&format!("  - name: {}\n", yaml_scalar(&row.name)));
    for (k, v) in row_pairs(row) {
        if k == "name" {
            continue;
        }
        s.push_str(&format!("    {}: {}\n", k, yaml_scalar(&v)));
    }
    s.push('\n');
    if !row.model_id.is_empty() {
        s.push_str(&format!("default_model: {}\n", yaml_scalar(&row.model_id)));
    }
    s.push('\n');
    s.push_str("slots:\n");
    if !think.slow_model.is_empty() {
        s.push_str(&format!("  t2: {}\n", yaml_scalar(&think.slow_model)));
    }
    if !think.fast_model.is_empty() {
        s.push_str(&format!("  t1f: {}\n", yaml_scalar(&think.fast_model)));
    }
    if !think.prof_model.is_empty() {
        s.push_str(&format!("  t1p: {}\n", yaml_scalar(&think.prof_model)));
    }
    s.push('\n');
    s.push_str("think:\n");
    if let Some(en) = think.enabled {
        s.push_str(&format!("  enabled: {}\n", en));
    }
    s
}

