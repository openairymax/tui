// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0


use super::{backoff, jittered, Compositor, Dead, FrameOutcome, RETRY_CAP};
use ratatui::backend::{Backend, TestBackend, WindowSize};
use ratatui::buffer::{Buffer, Cell as TermCell};
use ratatui::layout::{Position, Size};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};
use std::cell::Cell;
use std::io;

/// 造一个独立合成器与测试终端（互不共享状态）。
fn fixture() -> (Compositor, Terminal<TestBackend>) {
    let terminal = Terminal::new(TestBackend::new(80, 24)).expect("测试后端构造");
    (Compositor::new(), terminal)
}

/// 首帧成画的渲染回调（内容固定，便于比对上一帧）。
fn paint(frame: &mut Frame, text: &str) {
    frame.render_widget(Paragraph::new(text), frame.area());
}

/// §5A.3 W3 验收：静态界面连续 1000 帧成帧次数为 0（计数实证）。
#[test]
fn static_screen_draws_nothing_for_1000_frames() {
    let (mut compose, mut terminal) = fixture();
    let renders = Cell::new(0u64);
    // 闭包只捕获 &Cell（Copy），故可反复按值传给 frame
    let render = |f: &mut Frame| {
        renders.set(renders.get() + 1);
        paint(f, "static");
    };

    assert_eq!(
        compose.frame(&mut terminal, render),
        FrameOutcome::Drawn,
        "首帧必须成画"
    );
    assert_eq!(compose.drawn, 1, "首帧必须成画");
    assert_eq!(renders.get(), 1);

    for _ in 0..1000 {
        assert_eq!(
            compose.frame(&mut terminal, render),
            FrameOutcome::Skipped,
            "无脏不得成帧"
        );
    }
    assert_eq!(compose.drawn, 1, "静态界面不得再成帧");
    assert_eq!(compose.skipped, 1000, "1000 帧全部零绘制");
    assert_eq!(renders.get(), 1, "跳帧不得进入渲染回调");
}

/// 失效一次恰成帧一次：下一次失效前不再成帧。
#[test]
fn invalidate_produces_exactly_one_frame() {
    let (mut compose, mut terminal) = fixture();
    let renders = Cell::new(0u64);
    let render = |_f: &mut Frame| renders.set(renders.get() + 1);

    assert_eq!(compose.frame(&mut terminal, render), FrameOutcome::Drawn);
    compose.invalidate();
    assert_eq!(compose.frame(&mut terminal, render), FrameOutcome::Drawn);

    assert_eq!(compose.drawn, 2);
    assert_eq!(compose.skipped, 0);
    assert_eq!(renders.get(), 2);
}

/// 无失效时永不空转成帧（连续失效则按次成帧，不合并、不丢失）。
#[test]
fn frames_track_invalidations_without_drift() {
    let (mut compose, mut terminal) = fixture();
    let render = |_f: &mut Frame| {};

    assert_eq!(compose.frame(&mut terminal, render), FrameOutcome::Drawn);
    for _ in 0..32 {
        compose.invalidate();
        assert_eq!(compose.frame(&mut terminal, render), FrameOutcome::Drawn);
        assert_eq!(compose.frame(&mut terminal, render), FrameOutcome::Skipped);
    }
    assert_eq!(compose.drawn, 33);
    assert_eq!(compose.skipped, 32);
}

/// 重连退避曲线：指数上升并封顶 `RETRY_CAP`（§5A.3 W10 重连尝试）。
#[test]
fn retry_backoff_is_exponential_and_capped() {
    assert_eq!(backoff(1), 1, "首次故障冷却 1 轮");
    assert_eq!(backoff(2), 2);
    assert_eq!(backoff(3), 4);
    assert_eq!(backoff(6), 32);
    assert_eq!(backoff(7), RETRY_CAP, "第 7 次故障起封顶");
    assert_eq!(backoff(u32::MAX), RETRY_CAP, "封顶不得随故障数溢出");
}

/// IS-30 抖动：幅度落在 [底数, 底数×1.5] 内、封顶 `RETRY_CAP`、同序号可复现。
#[test]
fn retry_jitter_stays_in_window_and_is_reproducible() {
    let mut varied = false;
    for n in 1..=12u32 {
        let base = backoff(n);
        let j = jittered(n);
        assert!(j >= base, "抖动不得低于底数：n={n} base={base} j={j}");
        assert!(
            j <= base + base / 2,
            "抖动叠加不得超过 50%：n={n} base={base} j={j}"
        );
        assert!(j <= RETRY_CAP, "抖动不得突破上限：n={n} j={j}");
        assert_eq!(j, jittered(n), "同一故障序号的抖动必须可复现");
        if j > base {
            varied = true;
        }
    }
    assert!(varied, "抖动必须在部分序号上实际生效");
    assert_eq!(jittered(u32::MAX), RETRY_CAP, "封顶不得随故障数溢出");
}

/// IS-30 断网恢复：约 3s（60fps≈180 帧）持续写失败时画面暂停但不自旋，
/// 网络恢复后首帧即成画。冷却把 180 次请求压到有界重连次数。
#[test]
fn sustained_outage_recovers_after_three_seconds_of_frames() {
    let backend = FlakyBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("测试后端构造");
    let mut compose = Compositor::new();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "在线")),
        FrameOutcome::Drawn
    );

    // 断网：连续 180 帧（约 3s）全部降级，会话不退出。
    terminal
        .backend_mut()
        .failing
        .set(Some(io::ErrorKind::TimedOut));
    compose.invalidate();
    for _ in 0..180 {
        assert_eq!(
            compose.frame(&mut terminal, |f| paint(f, "不应出现")),
            FrameOutcome::Degraded,
            "断网期间只能降级，不得成帧或退出"
        );
    }
    assert!(
        compose.faults <= 10,
        "冷却须把 180 帧压到有界重连次数，实为 {}",
        compose.faults
    );
    assert!(
        terminal.backend().writes.get() < 200,
        "断网期间不得故障自旋，实写 {} 次",
        terminal.backend().writes.get()
    );

    // 网络恢复：至多再等一个退避窗口即重连成画（冷却中不触碰后端）。
    terminal.backend_mut().failing.set(None);
    let mut recovered = None;
    for i in 0..=RETRY_CAP {
        if compose.frame(&mut terminal, |f| paint(f, "恢复")) == FrameOutcome::Drawn {
            recovered = Some(i);
            break;
        }
    }
    let wait = recovered.expect("恢复后必须在退避窗口内成画");
    assert!(wait <= RETRY_CAP, "重连等待不得突破上限：{wait}");
    assert!(!compose.degraded(), "恢复后一帧即自愈");
    assert_eq!(compose.drawn, 2);
}

/// §5A.3 W10 验收：注入渲染回调 panic → 本层隔离、上一帧保留、随后自愈。
#[test]
fn render_panic_is_isolated_and_previous_frame_survives() {
    let (mut compose, mut terminal) = fixture();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "上一帧")),
        FrameOutcome::Drawn
    );
    let last_frame: Buffer = terminal.backend().buffer().clone();

    // 注入 panic：必须降级返回而非冒泡（无 panic 逃逸即会话存活）
    compose.invalidate();
    assert_eq!(
        compose.frame(&mut terminal, |_f| panic!("注入渲染 panic")),
        FrameOutcome::Degraded
    );
    assert!(compose.degraded(), "故障后须进入降级态");
    assert_eq!(compose.drawn, 1, "故障帧不得计入成帧");
    assert_eq!(
        terminal.backend().buffer(),
        &last_frame,
        "渲染故障必须保留上一帧"
    );

    // 冷却 1 轮（backoff(1)）：不触碰后端，仍为降级态
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "不应出现")),
        FrameOutcome::Degraded
    );
    assert_eq!(
        terminal.backend().buffer(),
        &last_frame,
        "冷却期内不得改动画面的任何像素"
    );

    // 冷却耗尽：正常回调可成帧，降级态自愈
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "自愈帧")),
        FrameOutcome::Drawn
    );
    assert!(!compose.degraded(), "成功一帧即自愈");
    assert_eq!(compose.drawn, 2, "自愈帧计入成帧");
}

/// 写失败注入后端：`failing` 置位后所有写操作按指定错误种类失败，其余委托
/// `TestBackend`；`writes` 计数后端被触碰的次数（用于断言冷却期零触碰）。
struct FlakyBackend {
    inner: TestBackend,
    failing: Cell<Option<io::ErrorKind>>,
    writes: Cell<u64>,
}

impl FlakyBackend {
    fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            failing: Cell::new(None),
            writes: Cell::new(0),
        }
    }

    /// 记一次写尝试；处于故障态则失败（模拟终端抖动或断开）。
    fn write(&self) -> io::Result<()> {
        self.writes.set(self.writes.get() + 1);
        if let Some(kind) = self.failing.get() {
            return Err(io::Error::new(kind, "注入写失败"));
        }
        Ok(())
    }
}

impl Backend for FlakyBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a TermCell)>,
    {
        self.write()?;
        self.inner.draw(content)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.write()?;
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.write()?;
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.write()?;
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.write()?;
        self.inner.clear()
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.write()?;
        self.inner.flush()
    }
}

/// §5A.3 W10 验收：注入后端写失败 → 降级为「会话继续、渲染暂停」并重连自愈。
#[test]
fn backend_write_failure_pauses_rendering_then_recovers() {
    let backend = FlakyBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("测试后端构造");
    let mut compose = Compositor::new();

    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "在线")),
        FrameOutcome::Drawn
    );
    assert!(!compose.degraded());

    // 终端抖动（超时）：可重试故障必须降级，且不得冒泡为致命错误
    terminal
        .backend_mut()
        .failing
        .set(Some(io::ErrorKind::TimedOut));
    compose.invalidate();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "不应出现")),
        FrameOutcome::Degraded
    );
    assert!(compose.degraded(), "写失败须进入降级态");
    assert_eq!(compose.drawn, 1, "写失败的帧不得计入成帧");

    // 冷却 1 轮内零后端触碰（否则形成故障自旋）
    let before = terminal.backend().writes.get();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "不应出现")),
        FrameOutcome::Degraded
    );
    assert_eq!(
        terminal.backend().writes.get(),
        before,
        "冷却期内不得触碰后端"
    );

    // 终端恢复：重连成功即自愈，画面继续推进
    terminal.backend_mut().failing.set(None);
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "重连")),
        FrameOutcome::Drawn
    );
    assert!(!compose.degraded(), "重连成功即自愈");
    assert_eq!(compose.drawn, 2);
}

/// §5.5 #6：终端消失（EPIPE）是终局——判定一次后不再触碰后端。
#[test]
fn dead_terminal_stops_rendering_for_good() {
    let backend = FlakyBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("测试后端构造");
    let mut compose = Compositor::new();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "在线")),
        FrameOutcome::Drawn
    );

    terminal
        .backend_mut()
        .failing
        .set(Some(io::ErrorKind::BrokenPipe));
    compose.invalidate();
    assert_eq!(
        compose.frame(&mut terminal, |f| paint(f, "不应出现")),
        FrameOutcome::Dead(Dead::Pipe)
    );
    let after = terminal.backend().writes.get();

    // 终局：后续任何帧请求都不得再触碰后端（死终端零自旋）
    for _ in 0..100 {
        compose.invalidate();
        assert_eq!(
            compose.frame(&mut terminal, |f| paint(f, "不应出现")),
            FrameOutcome::Dead(Dead::Pipe)
        );
    }
    assert_eq!(
        terminal.backend().writes.get(),
        after,
        "死亡判定后不得再写后端"
    );
}
