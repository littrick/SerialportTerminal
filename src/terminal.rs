use std::{marker::PhantomData, pin::Pin, sync::Arc};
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

pub struct Terminal {
    #[cfg(windows)]
    original_input_mode: Option<u32>,
    _marker: PhantomData<()>,
}

impl Terminal {
    pub fn new() -> Self {
        #[cfg(windows)]
        let original_input_mode = win_input::get_input_mode();

        crossterm::terminal::enable_raw_mode().expect("Failed to enable raw mode");

        #[cfg(windows)]
        win_input::enable_vt_input();

        Terminal {
            #[cfg(windows)]
            original_input_mode,
            _marker: PhantomData,
        }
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
        #[cfg(windows)]
        if let Some(mode) = self.original_input_mode {
            win_input::set_input_mode(mode);
        }
        let _ = crossterm::terminal::disable_raw_mode();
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

