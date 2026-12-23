// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// Copyright (c) 2026 SPHARX Ltd. All Rights Reserved.
//
// 终端挂断守望（0.1.21）：pts 对端关闭后的确定退出。
//
// 缺陷背景（285H 实证）：关闭终端窗口后 sshd 关闭 pty 主端，从端进入挂断
// 态——读永远返回 0 字节（EOF）、poll 永远就绪。crossterm 0.28 的 Unix
// 事件源在内层读循环里对 `Ok(0)` 既不终止也不上抛，`event::poll` 从此永不
// 返回：主循环连同顶部的信号检查（SIGHUP 标志）一并失联，进程以 100% CPU
// 自旋成为孤儿，单实例锁随之永占，之后每次启动都以 Soft 码 70 拒绝。
// 这是上游缺陷，循环内的任何检查都够不到——自旋发生在 poll 调用内部深处。
//
// 机制：独立守望线程对 stdin 做 `poll(events=0, 无限等)`——只有挂断类
// 事件（POLLHUP/POLLERR/POLLNVAL，无论请求与否都会回报）能唤醒，正常
// 输入不惊动，零常态开销；触发即尽力还原终端、落 exit 记录并以 Pipe 码
// 退出进程。主循环顶部另以同判据的零开销快照 `check()` 兜底，覆盖 poll
// 返回之后、下一拍进入之前的死亡窗口，走正常 RAII 还原路径。
//
// stdin 判据的边界：TUI 门禁保证 stdin/stdout 均为 TTY 后才进主循环，
// crossterm 在 isatty(0) 成立时恰好以 fd 0 作事件源——守望与事件源看的是
// 同一个 fd，不存在错位。非 Unix 平台无 pts 挂断语义（ConPTY 关闭由系统
// 直接终止进程），守望为空实现。

#[cfg(unix)]
use std::io;

/// 挂断类 revents 位：无论 `events` 请求与否，poll 都会回报。
#[cfg(unix)]
const HANGUP: libc::c_short =
    (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) as libc::c_short;

/// 启动守望线程。应在进入原始模式之后、进入主循环之前调用一次；
/// 线程随进程生存，无需停机句柄。
pub(crate) fn spawn() {
    #[cfg(unix)]
    {
        std::thread::Builder::new()
            .name("ttywatch".to_string())
            .spawn(watch)
            .map(|_| ())
            .unwrap_or_else(|e| {
                // 守望起不来只丧失「终端死亡即退」的保证，不拦主功能；
                // 主循环顶部的 check() 仍兜底。记 warn 留痕。
                log::warn!("engine/ttywatch: 守望线程启动失败（{e}），退化为循环内检测");
            });
    }
}

/// 对指定 fd 做一次零开销挂断快照（判据本体，`check()` 与用例共用）。
/// 非阻塞（timeout 0），每次 syscall 约微秒级。
#[cfg(unix)]
fn check_fd(fd: libc::c_int) -> bool {
    let mut fds = [libc::pollfd {
        fd,
        events: 0,
        revents: 0,
    }];
    // EINTR 等瞬态错误不算死：快照失败宁可保守放行。
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) };
    n > 0 && (fds[0].revents & HANGUP) != 0
}

/// 主循环顶部的零开销快照：终端已挂断即真。非 Unix 平台恒为假。
pub(crate) fn check() -> bool {
    #[cfg(unix)]
    {
        check_fd(libc::STDIN_FILENO)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// 守望主体：阻塞等待挂断；等不到就永远睡着，零常态开销。
#[cfg(unix)]
fn watch() {
    let mut fds = [libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: 0,
        revents: 0,
    }];
    loop {
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, -1) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            // poll 自身不可用（fd 状态已不可判）视同死亡，立即止损。
            die("poll 失败");
        }
        if (fds[0].revents & HANGUP) != 0 {
            die("POLLHUP");
        }
        fds[0].revents = 0;
    }
}

/// 挂断处置：尽力还原终端（此刻对端多半已不可见，写失败无妨），落
/// exit 记录供启动器链诊断，随后以 Pipe 码退出。进程退出顺带终结主
/// 循环里的上游自旋，并释放单实例 flock——这正是本模块存在的目的。
#[cfg(unix)]
fn die(cause: &'static str) -> ! {
    use crossterm::event::DisableMouseCapture;
    use crossterm::execute;
    use crossterm::terminal::LeaveAlternateScreen;

    let _ = crossterm::terminal::disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        crossterm::cursor::Show
    );
    log::warn!("engine/ttywatch: 终端已挂断（{cause}），守望退出");
    crate::engine::exit::record("ttywatch", crate::engine::exit::Code::Pipe);
    std::process::exit(crate::engine::exit::Code::Pipe.code());
}

#[cfg(test)]
mod tests {
    use super::HANGUP;

    /// 判据常量恰好覆盖三个挂断位，且不含普通就绪位。
    #[cfg(unix)]
    #[test]
    fn hangup_mask_is_exactly_the_three_fatal_bits() {
        assert_eq!(HANGUP, (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) as libc::c_short);
        assert_eq!(HANGUP & libc::POLLIN as libc::c_short, 0);
        assert_eq!(HANGUP & libc::POLLOUT as libc::c_short, 0);
    }

    /// 用管道读端构造「有效、非 TTY、且未挂断」的 stdin 形态：判据必须
    /// 放行（不报死），守望不得在健康会话里误杀。不能直接拿进程 stdin
    /// 断言——CI 的 fd 0 常被关闭，poll 会以 POLLNVAL 回报并判死，
    /// 那是无效 fd 而非健康会话的形态。
    #[cfg(unix)]
    #[test]
    fn check_is_lenient_without_interactive_stdin() {
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe 创建失败");
        assert!(!super::check_fd(fds[0]), "未挂断的管道 stdin 不得判死");
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }

    /// 非 Unix 平台恒为假，不参与判死。
    #[cfg(not(unix))]
    #[test]
    fn check_is_always_false_off_unix() {
        assert!(!super::check());
    }
}
