mod cli;
mod keys;
mod log;
mod serial;
mod terminal;

use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use cli::*;
use keys::{Action, KeyStateMachine};
use log::{LogConfig, Logger};
use serial::{SerialCmd, SerialConfig, SerialEvent, SerialIo};
use serialport::{DataBits, FlowControl, Parity, SerialPortInfo, StopBits};
use terminal::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
    time::{sleep_until, Instant},
};

pub async fn run_terminal() -> anyhow::Result<()> {
    install_panic_hook();

    let args = Args::parse();

    match args.command {
        Command::List => list()?,
        Command::Connect(args) => connect(args).await?,
    }

    Ok(())
}

fn list() -> anyhow::Result<()> {
    let ports = serialport::available_ports().context("Fail to get available serial ports")?;

    ports
        .iter()
        .for_each(|port| println!("{}", serialport2str(port)));

    Ok(())
}

fn serialport2str(info: &SerialPortInfo) -> String {
    let type_str = match &info.port_type {
        serialport::SerialPortType::UsbPort(i) => {
            let mut str = String::default();
            if let Some(p) = &i.product {
                str.push_str(&format!("{p}"));
            }

            str.push_str(&format!(", {:X}:{:X}", i.vid, i.pid));

            if let Some(sn) = &i.serial_number {
                str.push_str(&format!(", sn({sn})"));
            }

            if let Some(m) = &i.manufacturer {
                str.push_str(&format!(", manufacturer({m})"));
            }
            str
        }
        serialport::SerialPortType::PciPort => "PCI port".to_string(),
        serialport::SerialPortType::BluetoothPort => "Bluetooth port".to_string(),
        serialport::SerialPortType::Unknown => "Unknown".to_string(),
    };

    format!("[{}]: {}", info.port_name, type_str)
}

fn control_char_name(byte: u8) -> String {
    match byte {
        0x00 => "Ctrl+@".to_string(),
        0x01..=0x1a => format!("Ctrl+{}", (b'A' + byte - 1) as char),
        0x1b => "Ctrl+[".to_string(),
        0x1c => "Ctrl+\\".to_string(),
        0x1d => "Ctrl+]".to_string(),
        0x1e => "Ctrl+^".to_string(),
        0x1f => "Ctrl+_".to_string(),
        0x7f => "Ctrl+?".to_string(),
        0x20..=0x7e => (byte as char).to_string(),
        _ => format!("0x{byte:02X}"),
    }
}

fn help_text(escape: Option<u8>, log_enabled: Option<bool>) -> String {
    let Some(name) = escape.map(control_char_name) else {
        return "\r\n[serial] Local escape is disabled (--escape none).\r\n".to_string();
    };

    let log_desc = match log_enabled {
        None => "toggle log (requires --log)",
        Some(true) => "toggle log (on)",
        Some(false) => "toggle log (off)",
    };

    let rows = [
        ("?".to_string(), "show this help".to_string()),
        ("q".to_string(), "quit".to_string()),
        ("l".to_string(), log_desc.to_string()),
        (format!("{name} twice"), "send literal 0x01".to_string()),
    ];
    let width = rows.iter().map(|(key, _)| key.len()).max().unwrap_or(0) + 2;

    let mut text = format!("\r\n[serial] Escape prefix: {name}\r\n");
    for (key, desc) in rows {
        text.push_str(&format!("  {key:<width$}{desc}\r\n"));
    }
    text
}

async fn connect(args: ConnectArgs) -> anyhow::Result<()> {
    let escape = parse_escape(&args.escape)?;
    let logger = match &args.log {
        Some(path) => Some(Logger::start(&LogConfig {
            path: path.clone(),
            timestamps: args.log_timestamps,
        })?),
        None => None,
    };
    let log_sender = logger.as_ref().map(|logger| logger.sender());

    let data_bits = match args.data_bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        _ => DataBits::Eight,
    };
    let parity = match args.parity {
        ParityArg::None => Parity::None,
        ParityArg::Odd => Parity::Odd,
        ParityArg::Even => Parity::Even,
    };
    let stop_bits = match args.stop_bits {
        1 => StopBits::One,
        _ => StopBits::Two,
    };
    let flow_control = match args.flow_control {
        FlowArg::None => FlowControl::None,
        FlowArg::Software => FlowControl::Software,
        FlowArg::Hardware => FlowControl::Hardware,
    };
    let dtr = match args.dtr {
        DtrArg::On => Some(true),
        DtrArg::Off => Some(false),
        DtrArg::Keep => None,
    };
    let rts = match args.rts {
        RtsArg::On => Some(true),
        RtsArg::Off => Some(false),
        RtsArg::Keep => None,
    };

    if flow_control == FlowControl::Hardware && rts.is_some() {
        anyhow::bail!("--rts cannot be used together with --flow-control hardware");
    }

    let config = SerialConfig {
        port: args.port,
        baud_rate: args.baud_rate,
        data_bits,
        parity,
        stop_bits,
        flow_control,
        dtr,
        rts,
    };

    let (event_tx, mut event_rx) = mpsc::channel::<SerialEvent>(256);
    let mut io = Some(SerialIo::start(
        &config,
        event_tx.clone(),
        log_sender.clone(),
    )?);

    let terminal = Terminal::new().context("Failed to enable raw mode")?;
    let (mut reader, mut writer) = terminal.split();
    let banner = match escape.map(control_char_name) {
        Some(name) => format!(
            "Connected to serial port. Escape: {name} (press {name} ? for help).\r\n"
        ),
        None => "Connected to serial port. Local escape disabled.\r\n".to_string(),
    };
    writer.write_all(banner.as_bytes()).await?;
    writer.flush().await?;

    let mut cmd_tx = io.as_ref().map(|io| io.sender());
    let mut buf = vec![0u8; 4096];
    let mut responder = SizeResponder::new();
    let mut keys = KeyStateMachine::new(escape);
    let mut retry_at: Option<Instant> = None;
    let mut backoff = Duration::from_millis(500);

    loop {
        let retry_deadline = retry_at;

        tokio::select! {
            read = reader.read(&mut buf) => {
                let n = read?;
                if n == 0 {
                    break;
                }

                let mut quit = false;
                for action in keys.feed(&buf[..n]) {
                    match action {
                        Action::Forward(bytes) => {
                            let send_failed = match &cmd_tx {
                                Some(tx) => tx.send(SerialCmd::Write(bytes)).await.is_err(),
                                None => true,
                            };
                            if send_failed {
                                cmd_tx = None;
                            }
                        }
                        Action::Quit => quit = true,
                        Action::Help => {
                            let text =
                                help_text(escape, logger.as_ref().map(|logger| logger.is_enabled()));
                            writer.write_all(text.as_bytes()).await?;
                            writer.flush().await?;
                        }
                        Action::ToggleLog => match &logger {
                            Some(logger) => {
                                let enabled = logger.toggle();
                                let msg = if enabled {
                                    "\r\n[serial] log on\r\n"
                                } else {
                                    "\r\n[serial] log off\r\n"
                                };
                                writer.write_all(msg.as_bytes()).await?;
                                writer.flush().await?;
                            }
                            None => {
                                writer
                                    .write_all(
                                        b"\r\n[serial] no log configured (use --log <path>)\r\n",
                                    )
                                    .await?;
                                writer.flush().await?;
                            }
                        },
                        Action::Bell => {
                            writer.write_all(b"\x07").await?;
                            writer.flush().await?;
                        }
                    }
                }

                if quit {
                    break;
                }
            }
            event = event_rx.recv() => {
                match event {
                    Some(SerialEvent::Data(data)) => {
                        let (forward, replies) = responder.filter(&data);
                        if !forward.is_empty() {
                            writer.write_all(&forward).await?;
                            writer.flush().await?;
                        }
                        if let Some(tx) = &cmd_tx {
                            for reply in replies {
                                let _ = tx.send(SerialCmd::Write(reply)).await;
                            }
                        }
                    }
                    Some(SerialEvent::Disconnected(err)) => {
                        cmd_tx = None;
                        drop(io.take());
                        let msg = format!("\r\n[serial] disconnected: {err}; reconnecting...\r\n");
                        writer.write_all(msg.as_bytes()).await?;
                        writer.flush().await?;
                        retry_at = Some(Instant::now() + backoff);
                    }
                    None => {}
                }
            }
            _ = async move {
                match retry_deadline {
                    Some(deadline) => sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                retry_at = None;
                match SerialIo::start(&config, event_tx.clone(), log_sender.clone()) {
                    Ok(new_io) => {
                        cmd_tx = Some(new_io.sender());
                        io = Some(new_io);
                        backoff = Duration::from_millis(500);
                        writer
                            .write_all(b"\r\n[serial] reconnected\r\n")
                            .await?;
                        writer.flush().await?;
                    }
                    Err(e) => {
                        let msg = format!("\r\n[serial] reconnect failed: {e}\r\n");
                        writer.write_all(msg.as_bytes()).await?;
                        writer.flush().await?;
                        backoff = std::cmp::min(backoff * 2, Duration::from_secs(5));
                        retry_at = Some(Instant::now() + backoff);
                    }
                }
            }
        }
    }

    drop(event_rx);
    drop(cmd_tx);
    drop(io);
    drop(reader);
    drop(writer);

    eprintln!("Terminal session ended.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_control_chars() {
        assert_eq!(control_char_name(0x01), "Ctrl+A");
        assert_eq!(control_char_name(0x14), "Ctrl+T");
        assert_eq!(control_char_name(0x1d), "Ctrl+]");
        assert_eq!(control_char_name(0x7f), "Ctrl+?");
    }

    #[test]
    fn help_is_multiline_and_aligned() {
        let text = help_text(Some(0x01), Some(true));
        assert!(text.contains("Escape prefix: Ctrl+A"));
        assert!(text.contains("show this help"));
        assert!(text.contains("toggle log (on)"));
        assert!(text.contains("Ctrl+A twice"));
    }

    #[test]
    fn help_reflects_disabled_escape_and_missing_log() {
        assert!(help_text(None, None).contains("escape is disabled"));
        let text = help_text(Some(0x14), None);
        assert!(text.contains("Escape prefix: Ctrl+T"));
        assert!(text.contains("requires --log"));
    }
}
