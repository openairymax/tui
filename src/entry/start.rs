// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use anyhow::Result;
use clap::Parser;
use log::{debug, error, info, warn};
use ratatui::prelude::*;
use ratatui::TerminalOptions;
use std::io::{self, IsTerminal};
use std::time::Instant;

use crate::app::App;
use crate::engine::boot::Boot;
use super::mainloop::run_app;
use crate::{engine, style};

/// AgentRT Terminal User Interface
#[derive(Parser)]
#[command(
    name = "agentrt-tui",
    version = env!("AIRY_RT_VERSION"),
    about = "AgentRT Terminal User Interface",
)]
struct Cli {
    /// Gateway API base URL（缺省：读取 $AIRY_HOME/run/gateway.port 实际端口，
    /// 再回退 http://127.0.0.1:2027，与 airy_defaults.h 的默认端口一致）
    #[arg(long, env = "AGENTRT_GATEWAY_URL")]
    gateway_url: Option<String>,

    /// Agent 定义文件路径或裸 agent id（缺省：$AIRY_HOME/agents/main.agent.yaml，
    /// 两者都不存在时交由 gateway 用内置默认 spec）
    #[arg(short, long, env = "AIRY_AGENT_FILE")]
    agent_file: Option<String>,

    /// 会话恢复：加载上次会话历史（对标 Codex sessions / Claude /resume）
    #[arg(long, default_value_t = false)]
    resume: bool,

    /// 项目根目录（查找 AGENTS.md/CLAUDE.md 项目上下文；默认当前工作目录）
    #[arg(long)]
    project: Option<String>,

    /// 进程存活探针（0.1.20 P2-8）：输出一行自检帧后退出，不进入 TUI。
    /// 仅承诺可启动、可退出、可被 health probe 观察到；无渲染、无交互。
    #[arg(long, default_value_t = false)]
    probe: bool,
}

/// 0.1.6h：gateway 实际端口兜底。完整启动器在端口漂移后把实际端口
/// 固化到 $AIRY_HOME/run/gateway.port；此处读取之（仅数字），缺省 2027。
/// 固定 127.0.0.1：localhost 可能解析到 ::1，而 gateway 只绑 IPv4，
/// 新安装"网关拉取不到"的常见根因。
fn default_gateway_url() -> String {
    let home = crate::paths::airy_home();
    let port = std::fs::read_to_string(home.join("run").join("gateway.port"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "2027".to_string());
    format!("http://127.0.0.1:{port}")
}

/// A-9 H4：父进程（airy_cli）死亡联动。启动器被强杀时 CLI 经 PDEATHSIG
/// 退出，TUI 若不做同样绑定就会在重启窗口内残留为孤儿并抢占终端。Linux 下
/// 绑定 PR_SET_PDEATHSIG(SIGTERM)，并复查 getppid 处理「设置前父已死」竞态。
#[cfg(target_os = "linux")]
fn bind_parent_death() {
    unsafe {
        let ppid = libc::getppid();
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
            warn!(
                "PR_SET_PDEATHSIG 设置失败: {}（父死不自退，退化为手动关闭）",
                io::Error::last_os_error()
            );
            return;
        }
        if libc::getppid() != ppid {
            eprintln!("agentrt-tui: 启动器已退出，停止进入交互界面");
            std::process::exit(0);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn bind_parent_death() {}

/// D-11（0.1.21）：显式给出的 agent_file 解析不到时必须失败——静默降级会让
/// 调用方以为自己指定了角色，实际跑的是默认角色。缺省（未给 flag/env）时
/// 依次尝试安装态 `$AIRY_HOME/agents/main.agent.yaml`、裸 id `main`，都不
/// 存在则不下发 agent_file，由 gateway 用内置默认 spec（S-P0-01：发布包
/// 不再依赖 cwd 相对的 `agents/main.agent.yaml` 幽灵路径）。
fn resolve_agent_file(arg: Option<&str>) -> Option<String> {
    let home = crate::paths::airy_home();
    if let Some(arg) = arg.map(str::trim).filter(|s| !s.is_empty()) {
        let p = std::path::Path::new(arg);
        if let Ok(abs) = p.canonicalize() {
            return Some(abs.to_string_lossy().to_string());
        }
        let mut alts = Vec::new();
        if arg.contains('/') {
            alts.push(home.join(arg));
        } else {
            alts.push(home.join("agents").join(format!("{arg}.agent.yaml")));
            alts.push(home.join("agents").join(format!("{arg}.json")));
        }
        for alt in &alts {
            if let Ok(abs) = alt.canonicalize() {
                return Some(abs.to_string_lossy().to_string());
            }
        }
        let code = engine::exit::Code::Usage;
        engine::exit::record("agent", code);
        error!("agent_file 无法解析：{}（AIRY_HOME={}）", arg, home.display());
        eprintln!("❌ 找不到 agent 文件：{}", arg);
        eprintln!("   已尝试：{}", p.display());
        for a in &alts {
            eprintln!("   已尝试：{}", a.display());
        }
        eprintln!("   请传入存在的绝对路径，或改用 bare agent id。");
        eprintln!("❌ {}（退出码 {}）", code.human(), code.code());
        std::process::exit(code.code());
    }
    let dflt = home.join("agents").join("main.agent.yaml");
    if let Ok(abs) = dflt.canonicalize() {
        return Some(abs.to_string_lossy().to_string());
    }
    let dflt_json = home.join("agents").join("main.json");
    if let Ok(abs) = dflt_json.canonicalize() {
        return Some(abs.to_string_lossy().to_string());
    }
    info!("未找到 agent 定义（{}），交由 gateway 按默认 spec 运行", dflt.display());
    None
}

/// 网关地址解析（S-P1-01）：`--gateway-url` > `AGENTRT_GATEWAY_URL` >
/// `AIRY_GATEWAY_URL`（启动器/CLI 的既有变量名）> run/gateway.port 兜底。
fn pick_gateway_url(cli_val: Option<&str>) -> String {
    if let Some(v) = cli_val.map(str::trim).filter(|s| !s.is_empty()) {
        return v.to_string();
    }
    for key in ["AGENTRT_GATEWAY_URL", "AIRY_GATEWAY_URL"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    default_gateway_url()
}

#[tokio::main]
pub async fn run() {
    bind_parent_death();
    // 首帧预算的计时基准：进程进入 main 的第一时刻（§6.1 #1）。
    let boot = Boot::mark();

    // 键位表启动自检（X5-05）：同和弦重复绑定会让一侧静默失效，属配置
    // 缺陷而非运行时错误，故在任何终端副作用之前拒绝启动。
    if let Err(e) = engine::action::validate() {
        let code = engine::exit::Code::Internal;
        engine::exit::record("keymap", code);
        eprintln!("❌ 键位表冲突：{e}");
        eprintln!("❌ {}（退出码 {}）", code.human(), code.code());
        std::process::exit(code.code());
    }

    // 组件注册表启动自检（X3-06b）：重名或名称不合规会让按名取件落到错误
    // 组件，与键位表同属配置缺陷，故同样在终端副作用之前 fail-closed。
    if let Err(e) = engine::comp::reg::validate_builtin() {
        let code = engine::exit::Code::Internal;
        engine::exit::record("components", code);
        eprintln!("❌ 组件注册表异常：{e}");
        eprintln!("❌ {}（退出码 {}）", code.human(), code.code());
        std::process::exit(code.code());
    }

    // 参数解析先于一切门禁：探针必须在 TTY 检查之前裁决——它存在的理由
    // 正是「非 TTY 环境（CI／容器／串口）也要能判定二进制存活」，排在门禁
    // 之后则永远走不到（0.1.20 P2-8）。
    let mut cli = Cli::parse();
    if cli.probe {
        let url = pick_gateway_url(cli.gateway_url.as_deref());
        std::process::exit(crate::probe::run(&url));
    }

    // ── 0.1.21 手册 E：同一 AIRY_HOME 单实例 ──
    // 锁在参数解析/探针之后、任何终端副作用（日志文件、替代屏）之前获取：
    // 探针必须随时可用，而第二个交互实例要在进入替代屏前得到确定失败，
    // 而不是注册不上网关后静默悬死。
    let _single = match engine::single::acquire() {
        Ok(guard) => guard,
        Err(e) => {
            let code = engine::exit::Code::Soft;
            engine::exit::record("single", code);
            eprintln!("❌ {e}");
            eprintln!("❌ {}（退出码 {}）", code.human(), code.code());
            std::process::exit(code.code());
        }
    };

    // §6.1 #3：非 TTY 拒进。全屏渲染依赖可读写的交互终端；管道或重定向下
    // 强行进入只会把控制序列写进日志、并在死终端上反复失败。这里在任何
    // 副作用（日志文件、替代屏）之前裁决，并给出可行动的替代路径。
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        let code = engine::exit::Code::Usage;
        engine::exit::record("gate", code);
        eprintln!("❌ AirymaxRT TUI 需要交互式终端（stdin/stdout 均为 TTY）。");
        eprintln!("   当前为标准输入/输出被重定向或接入管道。");
        eprintln!("   改用行式对话：airy_cli（-p \"问题\"）");
        eprintln!("   或经启动器进入：airymaxrt");
        eprintln!("❌ {}（退出码 {}）", code.human(), code.code());
        std::process::exit(code.code());
    }

    // ── Phase 0: Initialize logging（写入文件，避免污染 TUI 画面）──
    if let Err(e) = engine::term::init_file_logger() {
        // 日志文件不可用时退回 stderr（仅启动期，进入 TUI 前）
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
            .format_timestamp_millis()
            .target(env_logger::Target::Stderr)
            .init();
        eprintln!("⚠ 日志文件不可用（{}），回退 stderr（warn 级）", e);
    }

    // 主题初始化（AIRY_TUI_THEME / COLORFGBG 自动适配浅色终端）
    style::init_from_env();

    info!("══════════════════════════════════════════");
    info!("  AgentRT TUI v{} starting", env!("AIRY_RT_VERSION"));
    info!("══════════════════════════════════════════");

    // 0.1.6h 修复：gateway 实际端口从 run/gateway.port 读取（完整启动器在
    // 端口漂移后固化；缺省 2027），并固定 127.0.0.1（localhost 可能解析
    // 到 ::1，而 gateway 只绑 IPv4 → 新安装"网关拉取不到"根因之一）。
    let gateway_url = pick_gateway_url(cli.gateway_url.as_deref());
    info!("CLI args parsed:");
    info!("  gateway_url = {}", gateway_url);
    info!("  agent_file  = {:?}", cli.agent_file);
    info!("  resume      = {}", cli.resume);
    info!("  project     = {:?}", cli.project);

    // ── Phase 1: Pre-flight checks ──
    let start_time = Instant::now();

    // Check if agent file exists（D-11：显式值解析不到即失败；缺省可缺省）
    cli.agent_file = resolve_agent_file(cli.agent_file.as_deref());
    info!("  agent_file resolved = {:?}", cli.agent_file);

    // ── Phase 2: Gateway 连接 ──
    // 传输全部由事件管道承载（D-15）：启动期探测在 run_tui 内经 ping 查询帧
    // 完成，离线时同样不阻塞首帧。
    info!("Using gateway at {} via event pipe", gateway_url);

    // ── Phase 3: Start TUI ──
    info!("Setting up terminal (raw mode + renderer)...");

    let tui_result = run_tui(&cli, &boot).await;

    // TERM/HUP 收敛（N-1 取证）：run_app 只在标志到达后正常返回，终端已由
    // RAII 守卫还原；此处落盘死因并按原信号自绝，父进程仍见 WIFSIGNALED。
    if let Some(sig) = engine::signal::take() {
        error!(
            "收到终止信号 SIG{}，终端已还原，按原信号退出",
            engine::signal::name(sig)
        );
        engine::exit::record_sig(sig);
        engine::signal::reraise(sig);
    }

    // ── Phase 4: Shutdown diagnostics ──
    let total_time = start_time.elapsed();
    match &tui_result {
        Ok(code) => info!("TUI exited normally ({}) after {:?}", code.human(), total_time),
        Err(e) => {
            error!("TUI exited with error after {:?}: {}", total_time, e);
            error!("  → Full error chain: {:#}", e);
            eprintln!("\n❌ TUI error: {}\n", e);
        }
    }
    info!("AgentRT TUI shutdown complete");

    match tui_result {
        Ok(code) => {
            engine::exit::record("run", code);
            if code.code() != 0 {
                std::process::exit(code.code());
            }
        }
        Err(_e) => {
            let code = engine::exit::Code::Internal;
            engine::exit::record("run", code);
            eprintln!("❌ {}（退出码 {}）\n", code.human(), code.code());
            std::process::exit(code.code());
        }
    }
}

async fn run_tui(cli: &Cli, boot: &Boot) -> Result<engine::exit::Code> {
    // T-03（P0-8）：崩溃瞬间先还原终端再打印 panic 报文，用户保住 shell。
    engine::term::install_panic_hook();
    // N-1：TERM/HUP 只置标志，主循环收敛退出后由 run() 还原并按原信号自绝。
    // 终端挂断守望（0.1.21）：pts 对端关闭后上游 crossterm 事件源会在
    // EOF 上永久自旋（见 engine::ttywatch 模块注释），循环内检查全部失联，
    // 必须由独立线程以 POLLHUP 裁决并强制退出。
    engine::signal::install();
    engine::ttywatch::spawn();

    // Setup terminal —— RAII 守卫：acquire 失败/任何后续路径（run_app Err、
    // panic、exec）退出作用域时 Drop 完整还原，终端状态永不滞留。
    // X8-07/X8-08：形态裁定读连续失败计数；显式环境变量仍优先。
    let requested = engine::screen::Mode::choose();
    let (mut guard, mode) = engine::term::TerminalGuard::acquire(requested)?;
    // 请求备用屏却回滚内联即记一次失败；真正进入备用屏则清零，
    // 下次启动恢复自动重试。
    match (requested, mode) {
        (engine::screen::Mode::Alt, engine::screen::Mode::Inline) => {
            let n = engine::ui_state::note_fail();
            warn!("engine/screen: 备用屏回滚内联（连续失败 {n} 次）");
        }
        (engine::screen::Mode::Alt, engine::screen::Mode::Alt) => engine::ui_state::reset(),
        _ => {}
    }
    // §5.5 #1：能力探测与首帧并发；结论在首帧后回收（晚到热修正）。
    // 声明在 guard 之后，Drop 逆序保证探测线程先于终端还原退出。
    let mut probe = engine::term::Probe::spawn();

    // 出帧写入统一经帧编码后端（X2-12a）：一帧在内存中编码完成后一次性
    // 写出；分片在转义序列边界处切（frame_io），不再按任意字节数截断。
    let backend = engine::backend::BufferedBackend::new(io::stdout());
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: mode.viewport(),
        },
    )
    .map_err(|e| {
        error!("Failed to create terminal backend: {}", e);
        e
    })?;
    info!(
        "engine/screen: 渲染器 {}（请求 {}）",
        mode.label(),
        requested.label()
    );
    // 此处起 guard 已在作用域：Terminal 构造失败经 `?` 返回时 Drop 还原
    // （修复原代码 raw mode 已开但还原链不可达的泄漏路径）。

    info!("Terminal initialized. Starting event loop.");

    // Create app state
    let mut app = App::new(cli.agent_file.as_deref().unwrap_or(""));
    // 事件管道（X1-26c）：运行轮与观察面读均经 airy_cli 事件流下发。挂接
    // 失败不拦启动，记录原因（诊断面板可读）；此后交互按管道不可用降级。
    if !app.attach_lane() {
        info!("Event pipe unavailable; interactive requests stay offline");
    }

    // 会话布局恢复（0.1.21 D-14）：sessions.json 只存 tab 结构与标题，
    // 消息正文的唯一权威在 mem_d；历史由主循环在水合就绪后按 conv 回填。
    // 文件缺失/损坏保持单 tab（对话仍可从 mem_d 还原）。
    app.restore_tabs();
    // D-13-04：任务态从服务端 agent.turns 恢复（阻断态才提示三选）。
    // C-15：同时凭 run_id 回放账本时间线，还原关闭前的任务进展。
    app.probe_restore_task_state();

    // ── Phase 3c: 项目上下文文件机制（AGENTS.md / CLAUDE.md 等价物，P1）──
    let project_dir = cli.project.as_ref().map(std::path::PathBuf::from);
    if app.load_project_context(project_dir.as_deref()) {
        info!("Project context loaded (AGENTS.md equivalent)");
    } else {
        debug!("No project context file found (AGENTS.md/CLAUDE.md)");
    }

    // ── Phase 3d: 会话恢复 --resume（Codex sessions / Claude /resume，P0）──
    // 启动早期镜像尚未水合，直接读 recent 只能拿到空集（旧实现因此形同
    // 空操作）。这里只登记待办，由主循环在 mem_d 水合就绪后执行。
    if cli.resume {
        app.request_resume(std::time::Instant::now());
    }

    // ── Phase 3b: 启动期连接探测与首帧并发（§6.1 #1）──
    // 健康探针异步落地，结果由主循环 poll_boot 热修正连接态；首绘不等网络。
    app.probe_connection();
    // C-19：槽位 effective 快照同批并发（徽标判据，静默落地）。
    app.probe_slots();
    info!("App state initialized. boot probe dispatched");

    // Main event loop
    let result = run_app(&mut terminal, &mut app, boot, probe.as_mut()).await;

    // Restore terminal —— T-03（P0-8）：每步独立容错，绝不 `?` 短路
    // （原还原链首步 disable_raw_mode 失败即跳过后续全部步骤，终端
    // 永久滞留备用屏/raw mode）；guard Drop 兜底，此为显式提前还原，
    // 保证 switch_to_cli exec 前终端已交还。
    info!("Restoring terminal...");
    guard.restore();
    info!("Terminal restored.");

    // 2026-08-17：F8 切换到 CLI——终端已恢复，用 airy_cli 替换当前进程
    // （exec 语义，同一终端由 CLI 接管；与 CLI 的 /tui 命令构成双向互切，
    // 无进程嵌套）。必须显式传 --legacy-tui：0.1.17 起 airy_cli 无参数且
    // stdio 为 tty 时默认启动全屏 TUI，exec 后会立刻重新进入 TUI，表现为
    // F8 无效（无法切到行式 CLI）。exec 失败（CLI 缺失等）时保留错误提示正常退出。
    if app.switch_to_cli {
        // 解析规则与事件源共用一处（engine::event::pipe::cli_bin）：AIRY_HOME/
        // HOME 均缺失时按 PATH 查找，不落 paths::airy_home() 的相对回退。
        let cli_bin = engine::event::pipe::cli_bin();
        info!("Switching to CLI: {}", cli_bin);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let err = cli_command(&cli_bin).exec();
            error!("exec airy_cli failed: {}", err);
            eprintln!("\n⚠ 无法切换到 CLI（{}）\n", err);
        }
        #[cfg(windows)]
        {
            let err = cli_command(&cli_bin).spawn();
            match err {
                Ok(mut child) => {
                    let _ = child.wait();
                }
                Err(e) => {
                    error!("spawn airy_cli failed: {}", e);
                    eprintln!("\n⚠ 无法切换到 CLI（{}）\n", e);
                }
            }
        }
        return Ok(engine::exit::Code::Ok);
    }

    result
}

/// F8 切换到 CLI 的命令构造：必须显式带 `--legacy-tui`。
/// airy_cli 自 0.1.17 起在 stdio 为 tty 且无参数时默认启动全屏 TUI，不带
/// 该参数时 exec 后会立刻重新进入 TUI，用户看到的就是「F8 无法切到 CLI」。
pub(super) fn cli_command(cli_bin: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(cli_bin);
    cmd.arg("--legacy-tui");
    cmd
}
