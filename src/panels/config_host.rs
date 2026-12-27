// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 宿主机信息探测：架构、系统、内存、CPU、GPU 与缓存快照。

/// 宿主机信息快照（采集一次后缓存）。
#[derive(Debug)]
pub(crate) struct HostInfo {
    pub(crate) arch: String,
    pub(crate) os: String,
    pub(crate) mem_total: String,
    pub(crate) mem_avail: String,
    pub(crate) cpu_model: String,
    pub(crate) cpu_cores: usize,
    pub(crate) gpu: String,
}

impl HostInfo {
    /// 单行摘要：`架构 · N 逻辑核 · 内存总量`。
    #[allow(dead_code)]
    pub(crate) fn summary_line(&self) -> String {
        format!("{} · {} 逻辑核 · {}", self.arch, self.cpu_cores, self.mem_total)
    }
}

pub(crate) fn host_info() -> &'static HostInfo {
    static INFO: std::sync::OnceLock<HostInfo> = std::sync::OnceLock::new();
    INFO.get_or_init(probe_host)
}

fn probe_host() -> HostInfo {
    let arch =
        cmd_first_line("uname", &["-m"]).unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let os = os_release_pretty()
        .or_else(|| cmd_first_line("uname", &["-sr"]))
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let (mem_total, mem_avail) = meminfo_gb();
    let (cpu_model, cpu_cores) = cpuinfo();
    let gpu = probe_gpu();
    HostInfo {
        arch,
        os,
        mem_total,
        mem_avail,
        cpu_model,
        cpu_cores,
        gpu,
    }
}

fn cmd_first_line(bin: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(bin).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if line.is_empty() {
        None
    } else {
        Some(line)
    }
}

fn os_release_pretty() -> Option<String> {
    let content = std::fs::read_to_string("/etc/os-release").ok()?;
    for l in content.lines() {
        if let Some(v) = l.strip_prefix("PRETTY_NAME=") {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn meminfo_gb() -> (String, String) {
    let mut total = 0.0f64;
    let mut avail = 0.0f64;
    if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
        for l in s.lines() {
            if total == 0.0 {
                if let Some(rest) = l.strip_prefix("MemTotal:") {
                    total = parse_kb(rest);
                }
            }
            if avail == 0.0 {
                if let Some(rest) = l.strip_prefix("MemAvailable:") {
                    avail = parse_kb(rest);
                }
            }
            if total > 0.0 && avail > 0.0 {
                break;
            }
        }
    }
    (fmt_gb(total), fmt_gb(avail))
}

fn parse_kb(rest: &str) -> f64 {
    rest.split_whitespace()
        .next()
        .and_then(|n| n.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn fmt_gb(kb: f64) -> String {
    if kb > 0.0 {
        format!("{:.1} GB", kb / 1024.0 / 1024.0)
    } else {
        "n/a".to_string()
    }
}

fn cpuinfo() -> (String, usize) {
    let mut cpu_model = String::from("n/a");
    let mut cores = 0usize;
    if let Ok(s) = std::fs::read_to_string("/proc/cpuinfo") {
        for l in s.lines() {
            if let Some(v) = l.strip_prefix("model name") {
                cpu_model = v.trim().trim_start_matches(':').trim().to_string();
            }
        }
        let logical = s.lines().filter(|l| l.starts_with("processor")).count();
        if logical > 0 {
            cores = logical;
        }
    }
    if cores == 0 {
        cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
    }
    (cpu_model, cores)
}

fn probe_gpu() -> String {
    if let Some(name) = cmd_first_line("nvidia-smi", &["--query-gpu=name", "--format=csv,noheader"])
    {
        return format!("NVIDIA {}", name);
    }
    if let Some(line) = cmd_first_line("rocm-smi", &["--showproductname"]) {
        let clean = line.split(':').next_back().unwrap_or(&line).trim();
        if !clean.is_empty() {
            return format!("AMD {}", clean);
        }
    }
    if std::path::Path::new("/dev/nvidia0").exists() {
        return "NVIDIA（/dev/nvidia0）".to_string();
    }
    if std::path::Path::new("/dev/kfd").exists() {
        return "AMD ROCm（/dev/kfd）".to_string();
    }
    if std::path::Path::new("/dev/dri").exists() {
        return "有显卡（/dev/dri）".to_string();
    }
    "无 / 未探测".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_gb_formats() {
        assert_eq!(fmt_gb(16.0 * 1024.0 * 1024.0), "16.0 GB");
        assert_eq!(fmt_gb(0.0), "n/a");
    }

    #[test]
    fn parse_kb_parses_meminfo_line() {
        assert_eq!(parse_kb("   16384 kB"), 16384.0);
        assert_eq!(parse_kb("nonsense"), 0.0);
    }

    #[test]
    fn probe_functions_never_panic() {
        let h = host_info();
        let _ = (&h.arch, &h.gpu);
    }
}
