use std::{
    marker::PhantomData,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
};
use tokio::io::{AsyncRead, AsyncWrite, Stdin, Stdout, stdin, stdout};

#[cfg(windows)]
mod win_input {
    use std::ffi::c_void;

    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;

    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn GetConsoleMode(h_console_handle: *mut c_void, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: *mut c_void, dw_mode: u32) -> i32;
    }

    /// 保存当前控制台输入模式，供退出时精确恢复。
    pub fn get_input_mode() -> Option<u32> {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0u32;
            (GetConsoleMode(handle, &mut mode) != 0).then_some(mode)
        }
    }

    pub fn set_input_mode(mode: u32) {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            SetConsoleMode(handle, mode);
        }
    }

    /// 打开 VT 输入，方向键/Home/End/F 键才会以 ESC 序列进入 stdin。
    pub fn enable_vt_input() -> bool {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return false;
            }
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_INPUT) != 0
        }
    }
}

static ORIGINAL_INPUT_MODE: AtomicU32 = AtomicU32::new(u32::MAX);
static RAW_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 幂等地恢复终端状态，Drop 和 panic hook 共用。
pub fn restore_terminal() {
    if RAW_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = crossterm::terminal::disable_raw_mode();
    }

    #[cfg(windows)]
    {
        let mode = ORIGINAL_INPUT_MODE.swap(u32::MAX, Ordering::SeqCst);
        if mode != u32::MAX {
            win_input::set_input_mode(mode);
        }
    }
}

pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
}

pub struct Terminal {
    _marker: PhantomData<()>,
}

impl Terminal {
    pub fn new() -> std::io::Result<Self> {
        #[cfg(windows)]
        if let Some(mode) = win_input::get_input_mode() {
            ORIGINAL_INPUT_MODE.store(mode, Ordering::SeqCst);
        }

        crossterm::terminal::enable_raw_mode()?;
        RAW_ACTIVE.store(true, Ordering::SeqCst);

        #[cfg(windows)]
        win_input::enable_vt_input();

        Ok(Terminal {
            _marker: PhantomData,
        })
    }

    pub fn split(self) -> (impl AsyncRead, impl AsyncWrite) {
        let terminal = Arc::new(self);
        let reader = TerminalReader {
            stdin: stdin(),
            _terminal: terminal.clone(),
        };

        let writer = TerminalWriter {
            stdout: stdout(),
            _terminal: terminal,
        };
        (reader, writer)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore_terminal();
    }
}

struct TerminalReader {
    stdin: Stdin,
    _terminal: Arc<Terminal>,
}

impl AsyncRead for TerminalReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.get_mut().stdin), cx, buf)
    }
}

struct TerminalWriter {
    stdout: Stdout,
    _terminal: Arc<Terminal>,
}

impl AsyncWrite for TerminalWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.get_mut().stdout), cx, buf)
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.get_mut().stdout), cx)
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.get_mut().stdout), cx)
    }
}

#[derive(Clone, Copy)]
enum CsiState {
    Normal,
    Esc,
    Csi,
}

/// 拦截远端发来的终端能力查询，并用本地控制台尺寸作答。
///
/// 远端 `resize(1)` / shell 函数通常发送
/// `ESC 7 ESC [ r ESC [ 999;999H ESC [ 6n ESC 8`，
/// 期待收到 `ESC [ rows;cols R`（CPR，行;列）。
pub struct SizeResponder {
    state: CsiState,
    seq: Vec<u8>,
}

impl SizeResponder {
    pub fn new() -> Self {
        Self {
            state: CsiState::Normal,
            seq: Vec::new(),
        }
    }

    /// 返回 (需要转发给屏幕的字节, 需要回写给串口的应答)。
    pub fn filter(&mut self, input: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut forward = Vec::with_capacity(input.len());
        let mut replies = Vec::new();

        for &b in input {
            match self.state {
                CsiState::Normal => {
                    if b == 0x1b {
                        self.seq.clear();
                        self.seq.push(b);
                        self.state = CsiState::Esc;
                    } else {
                        forward.push(b);
                    }
                }
                CsiState::Esc => {
                    self.seq.push(b);
                    if b == b'[' {
                        self.state = CsiState::Csi;
                    } else {
                        forward.extend_from_slice(&self.seq);
                        self.seq.clear();
                        self.state = CsiState::Normal;
                    }
                }
                CsiState::Csi => {
                    self.seq.push(b);
                    if (0x40..=0x7e).contains(&b) {
                        let params = &self.seq[2..self.seq.len() - 1];
                        let (cols, rows) =
                            crossterm::terminal::size().unwrap_or((80, 24));
                        if b == b'n' && params == b"6" {
                            // DSR -> CPR
                            replies.push(format!("\x1b[{rows};{cols}R").into_bytes());
                        } else if b == b't' && params == b"18" {
                            // 报告字符区域尺寸
                            replies.push(format!("\x1b[8;{rows};{cols}t").into_bytes());
                        } else {
                            forward.extend_from_slice(&self.seq);
                        }
                        self.seq.clear();
                        self.state = CsiState::Normal;
                    }
                }
            }
        }

        (forward, replies)
    }
}
