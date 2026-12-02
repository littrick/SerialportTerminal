use std::path::PathBuf;

use clap::{Args as ClapArgs, Parser, Subcommand, ValueEnum};

/// a serialport terminal
#[derive(Debug, Parser)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// list all available serial ports
    List,

    /// connect to a serial terminal
    Connect(ConnectArgs),
}

#[derive(Debug, ClapArgs)]
pub struct ConnectArgs {
    /// The serial port to use
    pub port: String,

    /// The baud rate to use
    #[arg(short, long, default_value_t = 115200)]
    pub baud_rate: u32,

    /// Number of data bits (5-8)
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(5..=8))]
    pub data_bits: u8,

    /// Parity: none, odd, even
    #[arg(long, value_enum, default_value_t = ParityArg::None)]
    pub parity: ParityArg,

    /// Number of stop bits (1 or 2)
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=2))]
    pub stop_bits: u8,

    /// Flow control: none, software, hardware
    #[arg(long, value_enum, default_value_t = FlowArg::None)]
    pub flow_control: FlowArg,

    /// DTR state on open: on, off, keep
    #[arg(long, value_enum, default_value_t = DtrArg::Keep)]
    pub dtr: DtrArg,

    /// RTS state after open: on, off, keep
    #[arg(long, value_enum, default_value_t = RtsArg::Keep)]
    pub rts: RtsArg,

    /// Escape prefix key: ^A, 0x01, a single ASCII char, or none
    #[arg(long, default_value = "^A")]
    pub escape: String,

    /// Append RX/TX traffic to this log file (created if missing)
    #[arg(long)]
    pub log: Option<PathBuf>,

    /// Prefix each log chunk with a UTC timestamp and RX/TX marker
    #[arg(long, requires = "log")]
    pub log_timestamps: bool,
}

/// 解析 `^A` / `0x01` / 单字符 / `none` 形式的 Escape 前缀。
pub fn parse_escape(value: &str) -> anyhow::Result<Option<u8>> {
    let value = value.trim();

    if value.eq_ignore_ascii_case("none") {
        return Ok(None);
    }

    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        let byte = u8::from_str_radix(hex, 16)
            .map_err(|_| anyhow::anyhow!("invalid hex escape: {value}"))?;
        return Ok(Some(byte));
    }

    if let Some(rest) = value.strip_prefix('^') {
        let mut chars = rest.chars();
        let ch = chars
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty escape sequence"))?;
        if chars.next().is_some() {
            anyhow::bail!("escape must be a single character, e.g. ^A");
        }

        let byte = match ch {
            '?' => 0x7f,
            '@' => 0x00,
            '[' => 0x1b,
            '\\' => 0x1c,
            ']' => 0x1d,
            '^' => 0x1e,
            '_' => 0x1f,
            c if c.is_ascii_alphabetic() => (c.to_ascii_uppercase() as u8) & 0x1f,
            _ => anyhow::bail!("invalid caret escape: {value}"),
        };
        return Ok(Some(byte));
    }

    let mut chars = value.chars();
    let ch = chars
        .next()
        .ok_or_else(|| anyhow::anyhow!("empty escape"))?;
    if chars.next().is_some() || !ch.is_ascii() {
        anyhow::bail!("escape must be a single ASCII char, ^X, 0xNN, or none");
    }

    Ok(Some(ch as u8))
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ParityArg {
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum FlowArg {
    None,
    Software,
    Hardware,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DtrArg {
    On,
    Off,
    Keep,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RtsArg {
    On,
    Off,
    Keep,
}
