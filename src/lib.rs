mod cli;
mod terminal;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use clap::Parser;
use cli::*;
use serialport::{DataBits, FlowControl, Parity, SerialPortInfo, StopBits};
use terminal::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};

pub async fn run_terminal() -> anyhow::Result<()> {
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

async fn connect(args: ConnectArgs) -> anyhow::Result<()> {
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

    let mut builder = serialport::new(&args.port, args.baud_rate)
        .data_bits(data_bits)
        .parity(parity)
        .stop_bits(stop_bits)
        .flow_control(flow_control)
        .timeout(Duration::from_millis(10));
    if let Some(dtr) = dtr {
        builder = builder.dtr_on_open(dtr);
    }

    let mut port = builder.open()?;
    if let Some(rts) = rts {
        port.write_request_to_send(rts)?;
    }
    let one_port = Arc::new(Mutex::new(port));
    let terminal = Terminal::new();
    let (mut reader, mut writer) = terminal.split();
    writer
        .write_all(b"Connected to serial port. Press `CTRL+A CTRL+A` to exit.\n")
        .await?;

    let port = one_port.clone();
    let read_task = async move {
        let mut buf = vec![0; 1024];
        let mut responder = SizeResponder::new();
        loop {
            let read_result = {
                let mut port = port.lock().await;
                port.read(buf.as_mut_slice())
            };

            match read_result {
                Ok(0) => {}
                Ok(len) => {
                    let (forward, replies) = responder.filter(&buf[..len]);
                    if !forward.is_empty() {
                        writer.write_all(&forward).await.unwrap();
                        writer.flush().await.unwrap();
                    }
                    if !replies.is_empty() {
                        let mut port = port.lock().await;
                        for reply in replies {
                            port.write_all(&reply).unwrap();
                            port.flush().unwrap();
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => {
                    eprintln!("Error: {}", e);
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
    };

    let port = one_port.clone();
    let write_task = async move {
        let mut buf = vec![0; 1024];
        let mut ctl_a_pressed = false;
        loop {
            let n = reader.read(buf.as_mut_slice()).await.unwrap();
            if n > 0 {
                if n == 1 {
                    if ctl_a_pressed && buf[0] == 0x01 {
                        println!("Ctrl+A Ctrl+A detected. Exiting...");
                        break;
                    }
                    ctl_a_pressed = buf[0] == 0x01; // Ctrl+A
                }

                let mut port = port.lock().await;
                port.write_all(&buf[..n]).unwrap();
                port.flush().unwrap();
            }
        }
    };

    tokio::select! {
        _ = read_task => {},
        _ = write_task => {}
    }

    eprintln!("Terminal session ended.");
    Ok(())
}
