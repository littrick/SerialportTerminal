use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::sync::mpsc;

#[derive(Clone, Debug)]
pub struct LogConfig {
    pub path: PathBuf,
    pub timestamps: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Direction {
    Rx,
    Tx,
}

impl Direction {
    fn label(self) -> &'static str {
        match self {
            Direction::Rx => "RX",
            Direction::Tx => "TX",
        }
    }
}

#[derive(Debug)]
pub struct LogEntry {
    pub direction: Direction,
    pub at: SystemTime,
    pub bytes: Vec<u8>,
}

impl LogEntry {
    pub fn new(direction: Direction, bytes: Vec<u8>) -> Self {
        Self {
            direction,
            at: SystemTime::now(),
            bytes,
        }
    }
}

/// 独立线程写日志，避免磁盘 I/O 阻塞串口会话。
pub struct Logger {
    tx: mpsc::Sender<LogEntry>,
    enabled: Arc<AtomicBool>,
}

impl Logger {
    pub fn start(config: &LogConfig) -> anyhow::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&config.path)?;

        let (tx, mut rx) = mpsc::channel::<LogEntry>(512);
        let enabled = Arc::new(AtomicBool::new(true));
        let timestamps = config.timestamps;
        let thread_enabled = enabled.clone();

        std::thread::Builder::new()
            .name("serial-log".into())
            .spawn(move || {
                let mut writer = BufWriter::new(file);
                while let Some(entry) = rx.blocking_recv() {
                    if !thread_enabled.load(Ordering::Relaxed) {
                        continue;
                    }
                    if write_entry(&mut writer, &entry, timestamps).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
                let _ = writer.flush();
            })?;

        Ok(Self { tx, enabled })
    }

    pub fn sender(&self) -> mpsc::Sender<LogEntry> {
        self.tx.clone()
    }

    /// 返回切换后的状态。
    pub fn toggle(&self) -> bool {
        !self.enabled.fetch_xor(true, Ordering::Relaxed)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

fn write_entry(
    writer: &mut BufWriter<File>,
    entry: &LogEntry,
    timestamps: bool,
) -> std::io::Result<()> {
    if timestamps {
        write!(
            writer,
            "[{} {}] ",
            timestamp(entry.at),
            entry.direction.label()
        )?;
    }
    writer.write_all(&entry.bytes)?;
    if timestamps {
        writer.write_all(b"\n")?;
    }
    Ok(())
}

/// UTC 时间，不引入额外日期库。
fn timestamp(at: SystemTime) -> String {
    let duration = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs() % 86_400;
    let millis = duration.subsec_millis();
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60,
        millis
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_timestamp() {
        let at = UNIX_EPOCH + std::time::Duration::from_millis(3_661_234);
        assert_eq!(timestamp(at), "01:01:01.234");
    }
}
