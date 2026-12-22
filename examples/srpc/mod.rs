//! S-RPC v1 client for a dedicated native program launched by tmux portfolio.
//! One writer and one reader may run concurrently. Any error ends the stream.
pub mod framed;

use std::{
    io::{self, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    time::Duration,
};

pub struct Sender(UnixStream);
pub struct Receiver(UnixStream);

pub fn open(timeout: Duration) -> io::Result<(Sender, Receiver)> {
    // Keep the opt-in string intact even when LLVM vectorizes comparisons.
    let flag = std::hint::black_box("--tmux-portfolio-srpc-v1");
    if std::env::args_os().nth(1).as_deref() != Some(flag.as_ref()) {
        return Err(io::Error::other("start from tmux portfolio S-RPC"));
    }
    let reader = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let writer = UnixStream::from(io::stdout().as_fd().try_clone_to_owned()?);
    reader.set_read_timeout(Some(timeout))?;
    writer.set_write_timeout(Some(timeout))?;
    Ok((Sender(writer), Receiver(reader)))
}

/// Negotiate binary frames with a waiting remote program.
pub fn open_framed(
    timeout: Duration,
) -> io::Result<(
    framed::FrameSender<UnixStream>,
    framed::FrameReceiver<UnixStream>,
)> {
    let (Sender(writer), Receiver(reader)) = open(timeout)?;
    framed::connect(reader, writer)
}

impl Sender {
    /// All bytes accepted locally. Use an application ACK for remote delivery.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.0.write_all(data)
    }
}
impl Receiver {
    /// Disable the read timeout while an application is waiting for new data.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    /// Read one complete, known-length payload, including embedded NULs.
    pub fn recv(&mut self, data: &mut [u8]) -> io::Result<()> {
        self.0.read_exact(data)
    }
}

// For variable-sized frames use BufReader with a protocol-specific length cap.
impl Read for Receiver {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.0.read(dst)
    }
}
