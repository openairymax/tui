// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// L1 模型目录投影（0.1.21 F10 模型自托管页）：解析
// `share/ops/templates/llama-models*.list` 与 `local/models/installed.env`，
// 纯函数、无 IO，文件读取由 app 层注入。
//
// 格式与 tools/scripts/ops/bin/airy-local 同源：
//   model|<name>|<asset>|<size>|<sha256>[|<repo>]
//   shard|<name>|<asset>|<size>|<sha256>   多分片模型的附加分片
//   args|<name>|<llama-server 参数>
//   mem|<name>|<size>
// 分层：user 层优先，curated 层兜底；args/mem 独立按同序查找（与
// airy_local_model_args / airy_local_model_mem 一致）。

use std::collections::{BTreeMap, BTreeSet};

/// 目录中的单个模型条目（已合并用户/出厂层与安装注册表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    pub name: String,
    /// 来源标记：`user`（用户 pin 层）、`curated`（默认优化名单）、
    /// `local`（已安装但不在当前两份清单中）。
    pub source: String,
    pub asset: String,
    /// 全部分片字节数之和。
    pub total_size: u64,
    /// 分片总数（含主分片，至少 1）。
    pub shard_count: usize,
    pub args: String,
    pub mem: String,
    pub installed: bool,
    pub active: bool,
}

/// 自托管模型目录（默认名单 + 已装事实）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Catalog {
    pub entries: Vec<ModelEntry>,
    /// 两份模板清单是否至少找到一份（false 时页面如实提示缺清单）。
    pub lists_found: bool,
}

#[derive(Debug, Default)]
struct Layer {
    models: Vec<RawModel>,
    shards: BTreeMap<String, Vec<u64>>,
    args: BTreeMap<String, String>,
    mem: BTreeMap<String, String>,
}

#[derive(Debug)]
struct RawModel {
    name: String,
    asset: String,
    size: u64,
}

#[derive(Debug, Default)]
struct RegEntry {
    asset: String,
    size: u64,
    sha256: String,
    shard_sizes: BTreeMap<usize, u64>,
}

#[derive(Debug, Default)]
struct Registry {
    active: String,
    models: BTreeMap<String, RegEntry>,
}

fn parse_layer(text: &str) -> Layer {
    let mut layer = Layer::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split('|');
        let Some(kind) = it.next() else {
            continue;
        };
        match kind {
            "model" => {
                let name = it.next().unwrap_or("").trim();
                let asset = it.next().unwrap_or("").trim();
                let size = it
                    .next()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                if name.is_empty() || asset.is_empty() {
                    continue;
                }
                if layer.models.iter().any(|m| m.name == name) {
                    continue;
                }
                layer.models.push(RawModel {
                    name: name.to_string(),
                    asset: asset.to_string(),
                    size,
                });
            }
            "shard" => {
                let name = it.next().unwrap_or("").trim();
                let _asset = it.next().unwrap_or("").trim();
                let size = it
                    .next()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                if name.is_empty() {
                    continue;
                }
                layer.shards.entry(name.to_string()).or_default().push(size);
            }
            "args" => {
                let name = it.next().unwrap_or("").trim();
                let rest: Vec<&str> = it.collect();
                let value = rest.join("|").trim().to_string();
                if name.is_empty() || value.is_empty() {
                    continue;
                }
                layer.args.entry(name.to_string()).or_insert(value);
            }
            "mem" => {
                let name = it.next().unwrap_or("").trim();
                let value = it.next().unwrap_or("").trim().to_string();
                if name.is_empty() || value.is_empty() {
                    continue;
                }
                layer.mem.entry(name.to_string()).or_insert(value);
            }
            _ => {}
        }
    }
    layer
}

fn parse_registry(text: &str) -> Registry {
    let mut reg = Registry::default();
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if key == "active_model" {
            reg.active = value.to_string();
            continue;
        }
        let Some(rest) = key.strip_prefix("model.") else {
            continue;
        };
        if let Some(pos) = rest.find(".shard.") {
            let name = &rest[..pos];
            let tail = &rest[pos + ".shard.".len()..];
            let Some((idx, field)) = tail.split_once('.') else {
                continue;
            };
            let Ok(i) = idx.parse::<usize>() else {
                continue;
            };
            if i < 2 || field != "size" {
                continue;
            }
            if let Ok(sz) = value.parse::<u64>() {
                reg.models
                    .entry(name.to_string())
                    .or_default()
                    .shard_sizes
                    .insert(i, sz);
            }
            continue;
        }
        let Some((name, field)) = rest.rsplit_once('.') else {
            continue;
        };
        let entry = reg.models.entry(name.to_string()).or_default();
        match field {
            "asset" => entry.asset = value.to_string(),
            "size" => entry.size = value.parse::<u64>().unwrap_or(0),
            "sha256" => entry.sha256 = value.to_string(),
            _ => {}
        }
    }
    reg
}

/// 合并用户层 / 出厂层 / 安装注册表，生成只读模型目录投影。
pub fn build_catalog(user: Option<&str>, curated: Option<&str>, registry: Option<&str>) -> Catalog {
    let user_layer = user.map(parse_layer);
    let curated_layer = curated.map(parse_layer);
    let reg = parse_registry(registry.unwrap_or(""));
    let mut entries = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    let layers: [(&Option<Layer>, &str); 2] = [(&user_layer, "user"), (&curated_layer, "curated")];
    for (layer_opt, source) in layers {
        let Some(layer) = layer_opt.as_ref() else {
            continue;
        };
        for m in &layer.models {
            if !seen.insert(m.name.clone()) {
                continue;
            }
            let args = user_layer
                .as_ref()
                .and_then(|l| l.args.get(&m.name))
                .or_else(|| curated_layer.as_ref().and_then(|l| l.args.get(&m.name)))
                .cloned()
                .unwrap_or_default();
            let mem = user_layer
                .as_ref()
                .and_then(|l| l.mem.get(&m.name))
                .or_else(|| curated_layer.as_ref().and_then(|l| l.mem.get(&m.name)))
                .cloned()
                .unwrap_or_default();
            let shard_sizes = layer.shards.get(&m.name).cloned().unwrap_or_default();
            let total_size = m.size + shard_sizes.iter().sum::<u64>();
            let installed = reg
                .models
                .get(&m.name)
                .map(|r| !r.sha256.is_empty())
                .unwrap_or(false);
            entries.push(ModelEntry {
                name: m.name.clone(),
                source: source.to_string(),
                asset: m.asset.clone(),
                total_size,
                shard_count: 1 + shard_sizes.len(),
                args,
                mem,
                installed,
                active: installed && reg.active == m.name,
            });
        }
    }

    // 已安装但不在当前清单中的模型：如实列出，不冒充默认名单。
    for (name, r) in &reg.models {
        if seen.contains(name) || r.asset.is_empty() || r.sha256.is_empty() {
            continue;
        }
        let total_size = r.size + r.shard_sizes.values().sum::<u64>();
        entries.push(ModelEntry {
            name: name.clone(),
            source: "local".to_string(),
            asset: r.asset.clone(),
            total_size,
            shard_count: 1 + r.shard_sizes.len(),
            args: String::new(),
            mem: String::new(),
            installed: true,
            active: reg.active == *name,
        });
    }

    Catalog {
        entries,
        lists_found: user_layer.is_some() || curated_layer.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURATED: &str = "\
version|1
model|qwen3.5-9b|Qwen3.5-9B-Q4_K_M.gguf|5680522464|aa|unsloth/Qwen3.5-9B-GGUF
args|qwen3.5-9b|-t 12 -c 16384
mem|qwen3.5-9b|9G
model|qwen4-35b-a3b-q4km|UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf|23664328800|d37d|unsloth/Qwen4-35B-A3B-GGUF
shard|qwen4-35b-a3b-q4km|UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf|11520258240|419b
args|qwen4-35b-a3b-q4km|-t 12 -c 8192
mem|qwen4-35b-a3b-q4km|40G
";

    #[test]
    fn parses_multishard_and_args_mem() {
        let cat = build_catalog(None, Some(CURATED), None);
        assert!(cat.lists_found);
        assert_eq!(cat.entries.len(), 2);
        let q4 = &cat.entries[1];
        assert_eq!(q4.name, "qwen4-35b-a3b-q4km");
        assert_eq!(q4.source, "curated");
        assert_eq!(q4.shard_count, 2);
        assert_eq!(q4.total_size, 23664328800 + 11520258240);
        assert_eq!(q4.args, "-t 12 -c 8192");
        assert_eq!(q4.mem, "40G");
        assert!(!q4.installed);
        assert!(!q4.active);
    }

    #[test]
    fn user_layer_overrides_curated_and_args_cross_layer() {
        let user = "\
model|qwen4-35b-a3b-q4km|my/qwen4-00001-of-00002.gguf|100|aa
args|qwen4-35b-a3b-q4km|-t 4
mem|qwen4-35b-a3b-q4km|8G
";
        let cat = build_catalog(Some(user), Some(CURATED), None);
        let q4 = cat
            .entries
            .iter()
            .find(|e| e.name == "qwen4-35b-a3b-q4km")
            .unwrap();
        assert_eq!(q4.source, "user");
        assert_eq!(q4.asset, "my/qwen4-00001-of-00002.gguf");
        assert_eq!(q4.shard_count, 1, "shard 行不跨层拼接");
        assert_eq!(q4.args, "-t 4");
        assert_eq!(q4.mem, "8G");
        // 用户层未覆盖的模型仍来自 curated
        assert!(cat
            .entries
            .iter()
            .any(|e| e.name == "qwen3.5-9b" && e.source == "curated"));
    }

    #[test]
    fn registry_marks_installed_and_active_including_shards() {
        let reg = "\
active_model=qwen4-35b-a3b-q4km
model.qwen4-35b-a3b-q4km.asset=UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf
model.qwen4-35b-a3b-q4km.size=23664328800
model.qwen4-35b-a3b-q4km.sha256=d37d
model.qwen4-35b-a3b-q4km.shard.count=2
model.qwen4-35b-a3b-q4km.shard.2.asset=UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf
model.qwen4-35b-a3b-q4km.shard.2.size=11520258240
model.qwen4-35b-a3b-q4km.shard.2.sha256=419b
model.custom-local.asset=custom.gguf
model.custom-local.size=2048
model.custom-local.sha256=beef
";
        let cat = build_catalog(None, Some(CURATED), Some(reg));
        let q4 = cat
            .entries
            .iter()
            .find(|e| e.name == "qwen4-35b-a3b-q4km")
            .unwrap();
        assert!(q4.installed);
        assert!(q4.active);
        let local = cat
            .entries
            .iter()
            .find(|e| e.name == "custom-local")
            .unwrap();
        assert_eq!(local.source, "local");
        assert_eq!(local.total_size, 2048);
        assert!(local.installed);
        assert!(!local.active);
    }

    #[test]
    fn missing_lists_is_flagged() {
        let cat = build_catalog(None, None, None);
        assert!(!cat.lists_found);
        assert!(cat.entries.is_empty());
    }
}
