// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

use anyhow::Result;
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, MouseEventKind},
    execute,
};
use log::{debug, info, warn};
use ratatui::prelude::*;
use std::io;
use std::time::{Duration, Instant};

use crate::app::{ActivePanel, App, Press};
use crate::budget::FIRST_FRAME_BUDGET_MS;
use crate::engine::backend::{SyncCaps, WriteLevel};
use crate::engine::boot::Boot;
use crate::engine::sched::{Beat, Cfg, Lane, Sched};
use crate::{engine, keys, present, style};

use super::mouse::{click, sel_begin, sel_drag, sel_finish};

/// 终端 IO 失败的统一出口（§5.5 #6）：死亡即静默退出（管道码），其余照常冒泡。
fn leave_on_dead(err: io::Error) -> Result<engine::exit::Code> {
    match engine::guard::probe(&err) {
        Some(dead) => {
            warn!("engine/guard: 终端已消失（{}），结束主循环", dead.code());
            Ok(engine::exit::Code::Pipe)
        }
        None => Err(err.into()),
    }
}

pub(super) async fn run_app<B: Backend + SyncCaps + WriteLevel>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    boot: &Boot,
    mut probe: Option<&mut engine::term::Probe>,
) -> Result<engine::exit::Code> {
    // 0.1.18 A 轨 §5A.3 W4：L4 调度层持有者，唯一节拍权威。时刻一律由本基准
    // 的单调毫秒注入（调度层禁止自取时钟），故节拍判定可被虚拟时钟直接驱动。
    let base = Instant::now();
    let mut sched = Sched::new(Cfg::from_env());
    // X8-06b：帧日志是可选诊断通道，开关关闭或路径不可用时整个对象不存在，
    // 对帧节拍与常驻内存均无影响。
    let mut frame_log = engine::framelog::FrameLog::from_env();
    // §6.1 #1：首帧耗时只上报一次；超预算告警，不阻塞、不重试。
    let mut first_drawn = false;
    // X5-07c：左键按住滚动轨道期间进入轨道拖动态；不在拖动态时拖动走拖选。
    let mut drag_track = false;

    // 0.1.18 A 轨 §5A.3 W3：L5 合成层持有者。全仓唯一成帧出口在此收敛，
    // 不再直调 terminal.draw。失效时刻由调度层给出——输入事件、节拍到期或
    // 面板数据落地才成帧，静止界面零绘制（"无脏跳帧"为运行期真实路径）。
    let mut compose = engine::compose::Compositor::new();

    // 0.1.18 B11（V11.1）：鼠标捕获终端序列的唯一执行点。Ctrl+M 只翻转
    // app.mouse_capture 状态，循环头检测到与当前终端态不一致时才发送
    // Enable/DisableMouseCapture——状态与序列不散落（SSoT）。
    //
    // 终端进入 alt-screen 时尚未捕获，故起点恒为 false（不是 app 默认值）：
    // 默认开启时首轮循环立即补发 EnableMouseCapture，关闭时不发。
    let mut mouse_on = false;

    loop {
        // N-1：TERM/HUP 到达即收敛退出；终端还原由 run_tui 返回后的 RAII 守卫
        // 完成，真实死因由 run() 按原信号重发。
        if engine::signal::pending().is_some() {
            return Ok(engine::exit::Code::Ok);
        }
        // 挂断快照兜底（0.1.21）：覆盖「poll 返回后、下拍等待前」终端已亡
        // 的窗口；守望线程管等待中的挂断，这里管缝隙，判据同一（POLLHUP）。
        if engine::ttywatch::check() {
            warn!("engine/ttywatch: 终端已挂断（循环内快照），结束主循环");
            return Ok(engine::exit::Code::Pipe);
        }
        let now_ms = base.elapsed().as_millis() as u64;
        // 单调时刻注入（U12）：应用层不自行读时钟，健康时长/时间线/诊断
        // 快照全部以主循环时刻为准。
        app.set_clock(now_ms);
        // 会话恢复回放（§6.1 #2）：100ms 节流逐条上屏，排空后落「已补账」。
        app.pump_replay(now_ms);
        // 历史还原（D-14）：mem_d 水合就绪后一次性按 conv 回填各 tab。
        if app.poll_history_restore() {
            sched.push(Lane::Panel);
        }
        // --resume 待办（r49）：水合就绪或等待超时后执行一次会话恢复。
        if app.poll_resume(std::time::Instant::now()) {
            sched.push(Lane::Panel);
        }
        let beats = sched.advance(now_ms);

        // 瞬态提示到期清退（0.1.19 L7 U7，TUI 方案 §6.3 #4）：队列只按
        // 注入时刻裁决，有提示消隐即补一帧，页面不停在过期内容上。
        let now = Instant::now();
        if app.toast_expire(now) {
            sched.push(Lane::Panel);
        }

        // leader 提示浮层到期（0.1.19 L7 U8，TUI 方案 §6.4 #7）：前缀键静置
        // 满 500ms 才浮出，浮出即补一帧。
        if app.leader_hint_due(now) {
            sched.push(Lane::Panel);
        }

        if app.mouse_capture != mouse_on {
            let res = if app.mouse_capture {
                execute!(io::stdout(), EnableMouseCapture)
            } else {
                execute!(io::stdout(), DisableMouseCapture)
            };
            if let Err(e) = res {
                if engine::guard::probe(&e).is_some() {
                    return leave_on_dead(e);
                }
                warn!("mouse capture switch failed: {}", e);
            }
            mouse_on = app.mouse_capture;
        }

        // 节拍启用态随界面状态同步。相位来源：chat 输入行的呼吸光标（Blink）、
        // 思考动效与 GCCP 节点旋转（Anim，仅回合进行中可见）、状态条时钟（Clock）、
        // 看板/事件流拉取（Hall，与 poll_hall 的面板判定一致）、审批轮询（Approvals）。
        sched.beat_set(Beat::Blink, app.active_panel == ActivePanel::Chat);
        sched.beat_set(Beat::Anim, app.loading || app.is_busy());
        sched.beat_set(Beat::Clock, true);
        sched.beat_set(
            Beat::Hall,
            matches!(app.active_panel, ActivePanel::Board | ActivePanel::Events),
        );
        sched.beat_set(Beat::Approvals, app.is_busy());
        // 依赖健康保活（U12 §6.12 #1/#3）：5s 一次的轻量端到端探测。
        // 与渲染降级解耦——降级期更需要知道依赖何时恢复。
        sched.beat_set(Beat::Health, true);

        // 看板/事件流面板数据拉取 + /chain、运维命令异步结果消费。上一帧超预算
        // 时抑制这类最低优先级工作：降级不阻塞渲染，也不引入第二套差异实现。
        if !sched.degraded() {
            app.poll_hall(beats.has(Beat::Hall));
            app.poll_chain();
            app.poll_ops();
        }
        // 健康探测：节拍到期发起一轮，结果按就绪消费（不阻塞主循环）。
        // 健康/自托管页在前台时用全量探测（自托管页已并入依赖健康摘要，
        // 只探 llm 会让 14 项依赖停留在旧值）。
        if beats.has(Beat::Health) {
            let full = matches!(
                app.active_panel,
                ActivePanel::Health | ActivePanel::SelfHost
            );
            app.start_health(full);
        }
        app.poll_health(now_ms);
        // 演化指标拉取结果消费（/evolution 打开期间续拉，空闲期早退无开销）。
        app.poll_evo(now_ms);
        // 自托管快照消费（/selfhost 或 Alt+S 打开期间续拉）。
        app.poll_selfhost(now_ms);
        // 批次五：/mem 检索结果与后端日志尾读快照消费（各自在途通道早退无开销）。
        app.poll_mem_mirror();
        app.poll_toolcat();
        app.poll_mem();
        app.poll_dlogs(now_ms);
        // 启动期连接探测结果消费（§6.1 #1）：晚到即热修正连接态，不阻塞首绘。
        app.poll_boot();
        app.poll_slots();
        app.poll_restore_task_state();
        // 在途请求结果消费（流式增量 / 结果落定 / 审批待决议）。空闲期内部早退
        // 无开销；busy 期它是唯一的流式与落定入口——等待期不再有独立内层循环。
        // 事件管道投影消费（X1-26c）：增量上屏与终态落定都经此，空闲期早退。
        // 空闲期后端回收（0.1.21）：后端子进程先亡时先收割再消费，避免
        // 僵尸滞留与「管道已死却无人察觉」。
        app.poll_backend();
        app.poll_lane();
        app.poll_pending(beats.has(Beat::Approvals));
        // 会话完成通知（§5.5 #5、§6.7 #4）：App 只生产语义，写出归终端层。
        // 仅支持 BEL 或写入失败（非 TTY）时用状态条兜底，保证完成反馈
        // 始终可见——通知是增强，不是唯一通道。
        if let Some(n) = app.take_notice() {
            match engine::term::notify(&n.title, &n.body) {
                Some(engine::notify::Method::Bell) => {
                    app.toast(n.body);
                    sched.push(Lane::Panel);
                }
                Some(method) => info!("engine/notify: 回合通知经 {} 投递", method.label()),
                None => {
                    app.toast(n.body);
                    sched.push(Lane::Panel);
                }
            }
        }
        // 消费到新内容（流式增量/工具事件/结果落定/面板数据）才排队：档位即优先级，
        // 非输入档搭最近一帧，窗口内的多次落地合并为一帧最终态。
        if let Some(lane) = app.take_landed() {
            sched.push(lane);
        }
        // hall 显式刷新（F6/F7、/board、/events、SSE 推送）：把 Hall 节拍提前到
        // 下一帧，拉取时刻仍由调度器裁决。
        if app.take_hall_force() {
            sched.beat_now(Beat::Hall);
        }

        // 失效裁决（§5A.3 W4）：节拍到期或调度器清算出待办帧即置脏。此处只报
        // 「何时失效」，不预判「是否成帧」——成帧/零绘制的判据唯一落在合成层。
        let pending = sched.take_frame();
        if beats.any() || pending {
            compose.invalidate();
        }
        // 唯一成帧出口（§3.6）：每轮无条件请求；未置脏即零绘制帧（不进渲染
        // 回调、不触碰后端）。零绘制帧无耗时可言，故帧耗时仅在成帧时上报。
        // 渲染故障（§5A.3 W10）在合成层收敛，此处**不冒泡**：事件循环与 daemon
        // 会话照常推进，降级态回写 App 由状态条示警（自愈后自动消隐）。
        let mut timer = engine::timer::Timer::new(Instant::now);
        timer.begin();
        let outcome = compose.frame(terminal, |f| {
            present::render(f, app);
            timer.lap(engine::frame::Stage::Compose);
        });
        // §5.5 #6：终端已消失（SSH 断开/窗口关闭）时立即退出，不在死终端
        // 上重试或补帧；终端已不可写，故走静默正常退出而非错误上报。
        if let engine::compose::FrameOutcome::Dead(dead) = outcome {
            warn!("engine/guard: 终端已消失（{}），结束主循环", dead.code());
            return Ok(engine::exit::Code::Pipe);
        }
        if outcome == engine::compose::FrameOutcome::Drawn {
            if !first_drawn {
                first_drawn = true;
                let ms = boot.elapsed_ms();
                if engine::boot::over_budget(ms) {
                    warn!(
                        "engine/boot: FIRST-FRAME {ms}ms 超预算 {FIRST_FRAME_BUDGET_MS}ms（告警不阻塞，后续帧照常）"
                    );
                } else {
                    info!("engine/boot: FIRST-FRAME {ms}ms（预算 {FIRST_FRAME_BUDGET_MS}ms）");
                }
            }
            timer.lap(engine::frame::Stage::Present);
            // X2-30b：写出档位随帧进入指标环，降级帧在采样里可辨，
            // 不会与优化后的好帧混为一谈。
            let mut costs = timer.finish();
            costs.set_ladder(terminal.backend().write_level().code());
            if let Some(sink) = frame_log.as_mut() {
                sink.record(&costs);
            }
            sched.note_frame(&costs);
        }
        app.render_degraded = compose.degraded();

        // 终端能力探测结论消费（§5.5 #1、§6.8 #3）：首帧后一次性回收并
        // join 探测线程，之后才允许进入事件轮询（stdin 单一读者）。结论
        // 与启动期 COLORFGBG 推断不同则热修正主题并补一帧，不重建终端。
        if let Some(probe) = probe.take() {
            let caps = probe.collect();
            // X2-13a / X9-01：DECRQM 2026 有肯定回执且实验开关
            // AIRY_TUI_EXP_FRAME_SYNC=1 时才启用同步包裹（默认关闭，回退逐段 write）。
            // 由后端在每片自包 `\e[?2026h/l`；未回包、明确不支持或开关未开则保持关闭。
            if caps.sync_usable() && crate::feature::gate::enabled("frame_sync") {
                terminal.backend_mut().apply_sync(true);
                info!("engine/probe: 同步输出可用（{:?}），实验开关已开，启用 2026 包裹", caps.sync_output);
                sched.push(Lane::Panel);
                compose.invalidate();
            }
            match caps.scheme {
                Some((scheme, src)) => {
                    let light = matches!(scheme, engine::probe::Scheme::Light);
                    if style::apply_scheme(light) {
                        info!("engine/probe: 明暗 {scheme:?}（来源 {src:?}），主题已热修正");
                        sched.push(Lane::Panel);
                        compose.invalidate();
                    }
                }
                None => debug!("engine/probe: 窗口内无明暗应答，沿用环境推断"),
            }
        }

        // 插入对话推进：请求完成后取一条排队输入提交（单 pending 槽，逐条消费）。
        // 计入输入档——用户消息即时成帧回显，不受合帧窗口约束。
        if app.step_insert_queue() {
            sched.push(Lane::Input);
        }

        // 事件等待：无事件时按调度器给出的最大等待挂起（空闲降频），有事件则
        // 立即唤醒并处理。终端无"失焦"语义，故不做失焦降帧。有瞬态提示在屏
        // 时按最近到期时刻收窄等待，避免空闲节拍（250ms）拖长消隐延迟。
        let mut wait = Duration::from_millis(sched.wait_ms());
        if let Some(left) = app.toast_wait(Instant::now()) {
            wait = wait.min(left);
        }
        if let Some(left) = app.leader_wait(Instant::now()) {
            wait = wait.min(left);
        }
        // §5.5 #6：输入通道死亡（EOF/EIO/连接断开）与成帧失败同一判据，
        // 一律按终局静默退出——终端消失后 poll 会持续失败，冒泡成 Err
        // 只会在死终端上打印错误，且进程无法被 shell 及时回收。
        let ready = match event::poll(wait) {
            Ok(ready) => ready,
            Err(e) => return leave_on_dead(e),
        };
        if !ready {
            continue;
        }

        let ev = match event::read() {
            Ok(ev) => ev,
            Err(e) => return leave_on_dead(e),
        };
        match ev {
            Event::Paste(text) => {
                // 输入档立即成帧：回显延迟不劣化（不受合帧窗口约束）
                sched.push(Lane::Input);
                // bracketed paste（2026-08-26）：向导编辑态插入字段；
                // 对话态在光标处插入输入框（API Key / 长文本粘贴可用）
                if app.wizard.active {
                    app.wizard.handle_paste(&text);
                } else {
                    app.input_paste(&text);
                }
            }
            Event::Key(key) => {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                sched.push(Lane::Input);
                // 键位分派 SSoT 在 keys（空闲态全量 match + busy 等待态受限
                // match，入口按 is_busy 自选）。退出信号区分 Ctrl+C 与 F8：
                // 前者是用户中断（130），后者是形态切换后的正常交还（0）。
                match keys::handle(app, key).await? {
                    keys::Flow::Exit => return Ok(engine::exit::Code::Ok),
                    keys::Flow::SigInt => return Ok(engine::exit::Code::SigInt),
                    keys::Flow::Continue => {}
                }
            }
            // 0.1.18 B11（V11.1）：滚轮滚动对话。捕获未开启时多数终端不
            // 投递鼠标事件；收到也安全（滚动契约钳位兜底）。修饰键语义：
            // Shift 翻页 / Ctrl 单行 / 默认 3 行（wheel_lines）。
            Event::Mouse(m) => {
                sched.push(Lane::Input);
                let shift = m.modifiers.contains(event::KeyModifiers::SHIFT);
                let ctrl = m.modifiers.contains(event::KeyModifiers::CONTROL);
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        app.select.clear();
                        if app.transcript_open {
                            app.transcript_wheel(true, app.wheel_lines(shift, ctrl));
                        } else if app.active_panel == ActivePanel::Focus {
                            app.focus_scroll_up();
                        } else {
                            app.wheel_up(app.wheel_lines(shift, ctrl));
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        app.select.clear();
                        if app.transcript_open {
                            app.transcript_wheel(false, app.wheel_lines(shift, ctrl));
                        } else if app.active_panel == ActivePanel::Focus {
                            app.focus_scroll_down();
                        } else {
                            app.wheel_down(app.wheel_lines(shift, ctrl));
                        }
                    }
                    // 左键点击（X5-07/11）：命中事实来自上一帧的落格快照，
                    // 决议点击与键盘 y/a/n 共用动作表落地。细粒度控件优先
                    // （X5-07c）：tab 胶囊与滚动轨道先于外壳分区判定，避免
                    // 在 tab/轨道上误起文本选区。
                    MouseEventKind::Down(event::MouseButton::Left) => {
                        match app.mouse_press(m.column, m.row) {
                            Press::Pass => {
                                click(app, m);
                                sel_begin(app, m.column, m.row);
                            }
                            Press::Tab => {}
                            Press::Track => drag_track = true,
                        }
                    }
                    // 拖选（X5-10a）：坐标按正文区钳位，拖出视口不丢选区；
                    // 轨道拖动态（X5-07c）下改为跟随指针定位滚动位置。
                    MouseEventKind::Drag(event::MouseButton::Left) => {
                        if drag_track {
                            app.mouse_drag(m.row);
                        } else {
                            sel_drag(app, m.column, m.row);
                        }
                    }
                    // 抬起（X5-10b）：有实际位移才复制，单击不触发；同时结束
                    // 轨道拖动态，下次拖动回到拖选。
                    MouseEventKind::Up(event::MouseButton::Left) => {
                        drag_track = false;
                        sel_finish(app);
                    }
                    _ => {}
                }
            }
            // 尺寸变化（跨平台启动稳定性）：ConPTY / tmux / 远程 pty 常在
            // 首帧后才回传真实 winsize。显式置脏补一帧，让 0x0 兜底视口
            // （backend::sane_size）尽快切到真实尺寸，不必等下一个时钟节拍。
            Event::Resize(_, _) => {
                sched.push(Lane::Panel);
            }
            _ => {}
        }
    }
}
