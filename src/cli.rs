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
