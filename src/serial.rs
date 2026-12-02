use std::{
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
use tokio::sync::mpsc;

use crate::log::{Direction, LogEntry};

pub const READ_TIMEOUT: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct SerialConfig {
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: DataBits,
    pub parity: Parity,
    pub stop_bits: StopBits,
    pub flow_control: FlowControl,
    pub dtr: Option<bool>,
    pub rts: Option<bool>,
}

#[derive(Debug)]
pub enum SerialCmd {
    Write(Vec<u8>),
    SetBaud(u32),
    SetDtr(bool),
    SetRts(bool),
    SetBreak(bool),
    Shutdown,
}

#[derive(Debug)]
pub enum SerialEvent {
    Data(Vec<u8>),
    Disconnected(String),
}

/// 独占串口的一对读写线程。
///
/// 读线程只负责 `read` 并把数据送到事件通道，写线程只消费命令，
/// 这样键盘输入不会被串口读阻塞，也不需要跨线程锁住端口。
pub struct SerialIo {
    cmd_tx: mpsc::Sender<SerialCmd>,
    stop: Arc<AtomicBool>,
}

impl SerialIo {
    pub fn start(
        config: &SerialConfig,
        events: mpsc::Sender<SerialEvent>,
        log: Option<mpsc::Sender<LogEntry>>,
    ) -> anyhow::Result<Self> {
        let mut port = open_port(config)?;
        if let Some(rts) = config.rts {
            port.write_request_to_send(rts)?;
        }

        let mut reader_port = port.try_clone()?;
        reader_port.set_timeout(READ_TIMEOUT)?;
        port.set_timeout(READ_TIMEOUT)?;

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<SerialCmd>(256);
        let stop = Arc::new(AtomicBool::new(false));
        let notified = Arc::new(AtomicBool::new(false));

        let reader_stop = stop.clone();
        let reader_notified = notified.clone();
        let reader_events = events.clone();
        let reader_log = log.clone();
        let mut reader = reader_port;
        thread::Builder::new()
            .name("serial-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !reader_stop.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            if let Some(log) = &reader_log {
                                let _ = log
                                    .try_send(LogEntry::new(Direction::Rx, buf[..n].to_vec()));
                            }
                            if reader_events
                                .blocking_send(SerialEvent::Data(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(e) => {
                            if !reader_notified.swap(true, Ordering::SeqCst) {
                                let _ = reader_events
                                    .blocking_send(SerialEvent::Disconnected(e.to_string()));
                            }
                            break;
                        }
                    }
                }
            })?;

        let writer_stop = stop.clone();
        let writer_notified = notified;
        let writer_log = log;
        let mut writer = port;
        thread::Builder::new()
            .name("serial-writer".into())
            .spawn(move || {
                while !writer_stop.load(Ordering::Relaxed) {
                    let Some(cmd) = cmd_rx.blocking_recv() else {
                        break;
                    };

                    let result: Result<(), String> = match cmd {
                        SerialCmd::Write(data) => {
                            let result = writer.write_all(&data).and_then(|_| writer.flush());
                            if result.is_ok() {
                                if let Some(log) = &writer_log {
                                    let _ = log.try_send(LogEntry::new(
                                        Direction::Tx,
                                        data.clone(),
                                    ));
                                }
                            }
                            result.map_err(|e| e.to_string())
                        }
                        SerialCmd::SetBaud(baud) => {
                            writer.set_baud_rate(baud).map_err(|e| e.to_string())
                        }
                        SerialCmd::SetDtr(on) => {
                            writer.write_data_terminal_ready(on).map_err(|e| e.to_string())
                        }
                        SerialCmd::SetRts(on) => {
                            writer.write_request_to_send(on).map_err(|e| e.to_string())
                        }
                        SerialCmd::SetBreak(on) => {
                            let result = if on {
                                writer.set_break()
                            } else {
                                writer.clear_break()
                            };
                            result.map_err(|e| e.to_string())
                        }
                        SerialCmd::Shutdown => break,
                    };

                    if let Err(e) = result {
                        if !writer_notified.swap(true, Ordering::SeqCst) {
                            let _ = events.blocking_send(SerialEvent::Disconnected(e));
                        }
                        break;
                    }
                }
            })?;

        Ok(Self { cmd_tx, stop })
    }

    pub fn sender(&self) -> mpsc::Sender<SerialCmd> {
        self.cmd_tx.clone()
    }
}

impl Drop for SerialIo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.try_send(SerialCmd::Shutdown);
    }
}

fn open_port(config: &SerialConfig) -> anyhow::Result<Box<dyn SerialPort>> {
    let mut builder = serialport::new(&config.port, config.baud_rate)
        .data_bits(config.data_bits)
        .parity(config.parity)
        .stop_bits(config.stop_bits)
        .flow_control(config.flow_control)
        .timeout(READ_TIMEOUT);
    if let Some(dtr) = config.dtr {
        builder = builder.dtr_on_open(dtr);
    }
    Ok(builder.open()?)
}
