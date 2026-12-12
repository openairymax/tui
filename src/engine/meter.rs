// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 后端计量包装（X8-05 / X8-06）：逐帧统计触碰单元格、写出字节与后端分段耗时。
//
// 两个薄包装，不改变渲染路径语义：
//   Writer<W>   统计实际写出的字节（含控制序列），不缓冲、不改写；
//   Metered<B>  统计 backend.draw 收到的单元格数，并给 draw / flush 打点。
// 计时只用于诊断，绝不参与控制流（成帧判定仍在 L4/L5，且不读这些值），因此
// 本模块取时钟不破坏调度层的「时刻注入 + 确定性重放」约束。
//
// 计数以 `Rc<Cell>` 共享：TUI 单线程渲染，Terminal 与两个包装层同属一个线程，
// 故不用原子量；`take()` 由主循环每帧调用一次，取走并清零。

use std::cell::Cell;
use std::io::{self, Write};
use std::rc::Rc;
use std::time::Instant;

use ratatui::backend::{Backend, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell as TermCell;
use ratatui::layout::{Position, Size};

use super::compose::FrameSync;

/// 单帧计量结果（取走后计数归零，下一帧从零累加）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Count {
    /// 本帧触碰的单元格数（ratatui 只交出变化过的单元格）。
    pub cells: u32,
    /// 本帧写出的字节数。
    pub bytes: u32,
    /// 后端 draw 耗时（编码 + 写系统调用）。
    pub write_us: u32,
    /// 后端 flush 耗时。
    pub flush_us: u32,
}

/// 跨层共享的计数器：写侧、后端侧写，主循环读。
#[derive(Default)]
pub(crate) struct Counters {
    cells: Cell<u32>,
    bytes: Cell<u32>,
    write_us: Cell<u32>,
    flush_us: Cell<u32>,
}

impl Counters {
    /// 新建共享计数器。
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    /// 取走本帧计量并清零。
    pub(crate) fn take(&self) -> Count {
        Count {
            cells: self.cells.replace(0),
            bytes: self.bytes.replace(0),
            write_us: self.write_us.replace(0),
            flush_us: self.flush_us.replace(0),
        }
    }

    fn add(slot: &Cell<u32>, delta: u32) {
        slot.set(slot.get().saturating_add(delta));
    }
}

/// 字节计数写入器：包住真实 stdout（或测试用缓冲），只统计不干预。
pub(crate) struct Writer<W> {
    inner: W,
    counters: Rc<Counters>,
}

impl<W: Write> Writer<W> {
    pub(crate) fn new(inner: W, counters: Rc<Counters>) -> Self {
        Self { inner, counters }
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        Counters::add(&self.counters.bytes, u32::try_from(n).unwrap_or(u32::MAX));
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 单元格计数与分段计时的后端包装：所有调用原样下传，错误不改写。
pub(crate) struct Metered<B> {
    inner: B,
    counters: Rc<Counters>,
}

impl<B: Backend> Metered<B> {
    pub(crate) fn new(inner: B, counters: Rc<Counters>) -> Self {
        Self { inner, counters }
    }
}

/// 计时结果钳到 u32（单段超过 71 分钟无诊断意义）。
fn us(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX)
}

impl<B: Backend> Backend for Metered<B> {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a TermCell)>,
    {
        let start = Instant::now();
        let mut n: u32 = 0;
        let res = self.inner.draw(content.inspect(|_| {
            n = n.saturating_add(1);
        }));
        Counters::add(&self.counters.cells, n);
        Counters::add(&self.counters.write_us, us(start));
        res
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        let start = Instant::now();
        let res = self.inner.flush();
        Counters::add(&self.counters.flush_us, us(start));
        res
    }
}

/// 同步输出括约（IS-15 / X2-13）：DEC 2026 由 crossterm 以命令形式排队，
/// 与内容写走同一个 writer，字节序天然正确。end 负责冲刷——Begin/End 单独
/// 排队不会自己落到终端，不冲刷等于整帧不显示。
impl<W: Write> FrameSync for Metered<CrosstermBackend<W>> {
    fn begin_frame(&mut self) -> io::Result<()> {
        crossterm::queue!(self.inner, crossterm::terminal::BeginSynchronizedUpdate)
    }

    fn end_frame(&mut self) -> io::Result<()> {
        crossterm::queue!(self.inner, crossterm::terminal::EndSynchronizedUpdate)?;
        // Backend 与 Write 都提供 flush，此处要的是把排队字节真正写出去。
        std::io::Write::flush(&mut self.inner)
    }
}

/// `Write` 的转发（聚类后端本身是写入器；字节计数在更内层完成）。
/// ratatui 0.28 的 `Backend` 不蕴含 `Write`，故此处显式要求两者。
impl<B: Backend + Write> Write for Metered<B> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        // 后端同时具备 `Backend::flush` 与 `Write::flush`，此处转发的是后者
        // （本 impl 实现的是 `Write`），故显式限定，避免方法解析歧义。
        Write::flush(&mut self.inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Widget;

    /// 固定内容的写入器：接受全部字节，不落盘。
    struct Sink;

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// 写出的字节按实际调用累加，flush 不计字节。
    #[test]
    fn writer_counts_written_bytes() {
        let counters = Counters::new();
        let mut w = Writer::new(Sink, Rc::clone(&counters));
        w.write_all(b"abc").unwrap();
        w.write_all(&[0u8; 7]).unwrap();
        w.flush().unwrap();
        let c = counters.take();
        assert_eq!(c.bytes, 10);
        assert_eq!(counters.take().bytes, 0, "取走后必须归零");
    }

    /// 后端 draw 的单元格数与写字节都被采集；尺寸查询不计入。
    #[test]
    fn backend_counts_cells_and_bytes_per_frame() {
        let counters = Counters::new();
        let inner = TestBackend::new(20, 4);
        let mut backend = Metered::new(inner, Rc::clone(&counters));

        let area = ratatui::layout::Rect::new(0, 0, 20, 4);
        let para = ratatui::widgets::Paragraph::new("hello");
        let mut buf = ratatui::buffer::Buffer::empty(area);
        para.render(area, &mut buf);
        // 直接下发整块缓冲，模拟一帧的差异集合。
        backend
            .draw(buf.content.iter().enumerate().map(|(i, c)| {
                (
                    (i % 20) as u16,
                    (i / 20) as u16,
                    c,
                )
            }))
            .unwrap();

        let c = counters.take();
        assert_eq!(c.cells, 80, "20×4 个单元格全部触碰");
        assert_eq!(counters.take().cells, 0, "取走后单元格计数归零");
    }

    /// 取走即清零：两帧不会互相累加。
    #[test]
    fn counters_reset_between_frames() {
        let counters = Counters::new();
        Counters::add(&counters.cells, 5);
        Counters::add(&counters.bytes, 9);
        assert_eq!(
            counters.take(),
            Count {
                cells: 5,
                bytes: 9,
                ..Count::default()
            }
        );
        assert_eq!(counters.take(), Count::default());
    }

    /// 后端错误原样透传，不得被计量层吞掉（否则终端消失判定失效）。
    #[test]
    fn backend_errors_pass_through_unchanged() {
        struct Dead(TestBackend);
        impl Write for Dead {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "dead"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl Backend for Dead {
            fn draw<'a, I>(&mut self, _: I) -> io::Result<()>
            where
                I: Iterator<Item = (u16, u16, &'a TermCell)>,
            {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "dead"))
            }
            fn hide_cursor(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn show_cursor(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn get_cursor_position(&mut self) -> io::Result<Position> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "dead"))
            }
            fn set_cursor_position<P: Into<Position>>(&mut self, _: P) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "dead"))
            }
            fn clear(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn size(&self) -> io::Result<Size> {
                Ok(Size::new(1, 1))
            }
            fn window_size(&mut self) -> io::Result<WindowSize> {
                self.0.window_size()
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let counters = Counters::new();
        let mut backend = Metered::new(Dead(TestBackend::new(4, 2)), Rc::clone(&counters));
        let err = backend
            .draw(std::iter::empty::<(u16, u16, &TermCell)>())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe, "错误种类必须原样透传");
        assert_eq!(counters.take().cells, 0, "失败帧不得计入单元格");
    }
}
