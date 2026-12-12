// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// JSONL 帧日志（X8-06b）：`AIRY_TUI_FRAME_LOG` 开启时逐帧落一行，供离线复算。
//
// 一行一帧、一次 write 落盘（追加打开），并发或中途被杀不会撕裂行；写入失败
// 即停用并告警一次——诊断通道不得反过来拖慢或阻断渲染主循环。字段集合与
// `engine::frame::Sample` 一一对应，跨版本只追加不重命名，老行仍可解析。

use std::io::Write;

use super::frame::Sample;

/// 开关环境变量：`1/true/yes/on` 视为开启，其余（含未设置）关闭。
const ENV: &str = "AIRY_TUI_FRAME_LOG";

/// 文件名：落在 `paths::log_dir()`，与 daemon 日志同目录便于一并取证。
const FILE: &str = "tui-frames.jsonl";

/// 帧日志句柄。`off` 置位后不再尝试写入（避免坏路径每帧一条告警）。
pub(crate) struct Log {
    file: std::fs::File,
    off: bool,
}

impl Log {
    /// 按环境变量与日志目录打开；任何一步失败都返回 None（诊断通道可选）。
    pub(crate) fn from_env() -> Option<Self> {
        if !enabled() {
            return None;
        }
        let dir = crate::paths::log_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!("engine/framelog: 建目录 {} 失败（{e}），帧日志关闭", dir.display());
            return None;
        }
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(FILE))
        {
            Ok(file) => Some(Self { file, off: false }),
            Err(e) => {
                log::warn!(
                    "engine/framelog: 打开 {} 失败（{e}），帧日志关闭",
                    dir.join(FILE).display()
                );
                None
            }
        }
    }

    /// 追加一帧。首写失败即停用（不重试、不反复告警）。
    pub(crate) fn write(&mut self, sample: &Sample) {
        if self.off {
            return;
        }
        if let Err(e) = self.file.write_all(line(sample).as_bytes()) {
            log::warn!("engine/framelog: 写入失败（{e}），帧日志停用");
            self.off = true;
        }
    }
}

/// 单行 JSON 编码（定字段、定序、无空格，便于按列比较）。
pub(crate) fn line(s: &Sample) -> String {
    format!(
        "{{\"frame\":{},\"layout_us\":{},\"diff_us\":{},\"write_us\":{},\"flush_us\":{},\
         \"present_us\":{},\"total_us\":{},\"cells\":{},\"bytes\":{}}}\n",
        s.frame,
        s.layout_us,
        s.diff_us(),
        s.write_us,
        s.flush_us,
        s.present_us,
        s.total_us(),
        s.cells,
        s.bytes
    )
}

/// 开关解析：只认显式真值，避免 `AIRY_TUI_FRAME_LOG=0` 被当成开启。
fn enabled() -> bool {
    let Ok(raw) = std::env::var(ENV) else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::lock_env;

    fn fixture() -> Sample {
        Sample {
            frame: 42,
            layout_us: 120,
            present_us: 300,
            write_us: 150,
            flush_us: 30,
            cells: 17,
            bytes: 480,
        }
    }

    /// X8-06b：一行必须可被标准 JSON 解析，且字段齐全、数值与采样一致。
    #[test]
    fn line_is_valid_json_with_derived_fields() {
        let text = line(&fixture());
        assert!(text.ends_with("}\n"), "每行自成一行");
        assert_eq!(text.matches('\n').count(), 1, "一行一帧，不得多行");
        let v: serde_json::Value = serde_json::from_str(text.trim()).expect("必须是合法 JSON");
        assert_eq!(v["frame"], 42);
        assert_eq!(v["layout_us"], 120);
        assert_eq!(v["present_us"], 300);
        assert_eq!(v["write_us"], 150);
        assert_eq!(v["flush_us"], 30);
        assert_eq!(v["cells"], 17);
        assert_eq!(v["bytes"], 480);
        assert_eq!(v["diff_us"], 120, "diff = present - write - flush");
        assert_eq!(v["total_us"], 420, "total = layout + present");
    }

    /// 开关取值：只有显式真值开启，其余一律关闭。
    #[test]
    fn env_switch_accepts_only_explicit_truthy_values() {
        let _g = lock_env();
        let saved = std::env::var(ENV).ok();
        let cases = [
            (Some("1"), true),
            (Some("TRUE"), true),
            (Some(" on "), true),
            (Some("yes"), true),
            (Some("0"), false),
            (Some(""), false),
            (Some("debug"), false),
            (None, false),
        ];
        for (raw, want) in cases {
            match raw {
                Some(v) => std::env::set_var(ENV, v),
                None => std::env::remove_var(ENV),
            }
            assert_eq!(enabled(), want, "raw={raw:?}");
        }
        match saved {
            Some(v) => std::env::set_var(ENV, v),
            None => std::env::remove_var(ENV),
        }
    }

    /// 关闭时不建文件、不留句柄。
    #[test]
    fn disabled_writes_nothing() {
        let _g = lock_env();
        let dir = tempfile::tempdir().expect("临时目录");
        let saved_log = std::env::var("AIRY_LOG_DIR").ok();
        let saved_env = std::env::var(ENV).ok();
        std::env::set_var("AIRY_LOG_DIR", dir.path());
        std::env::remove_var(ENV);

        assert!(Log::from_env().is_none());
        assert!(!dir.path().join(FILE).exists(), "关闭时不得创建文件");

        match saved_log {
            Some(v) => std::env::set_var("AIRY_LOG_DIR", v),
            None => std::env::remove_var("AIRY_LOG_DIR"),
        }
        match saved_env {
            Some(v) => std::env::set_var(ENV, v),
            None => std::env::remove_var(ENV),
        }
    }

    /// 开启时逐帧追加，两帧即两行，且都能解析。
    #[test]
    fn enabled_appends_one_line_per_frame() {
        let _g = lock_env();
        let dir = tempfile::tempdir().expect("临时目录");
        let saved_log = std::env::var("AIRY_LOG_DIR").ok();
        let saved_env = std::env::var(ENV).ok();
        std::env::set_var("AIRY_LOG_DIR", dir.path());
        std::env::set_var(ENV, "1");

        let mut log = Log::from_env().expect("开启后必须能打开");
        log.write(&fixture());
        log.write(&fixture());
        drop(log);

        let raw = std::fs::read_to_string(dir.path().join(FILE)).expect("日志必须落盘");
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2, "逐帧一行");
        for l in lines {
            let v: serde_json::Value = serde_json::from_str(l).expect("每行合法 JSON");
            assert_eq!(v["cells"], 17);
        }

        match saved_log {
            Some(v) => std::env::set_var("AIRY_LOG_DIR", v),
            None => std::env::remove_var("AIRY_LOG_DIR"),
        }
        match saved_env {
            Some(v) => std::env::set_var(ENV, v),
            None => std::env::remove_var(ENV),
        }
    }
}
