//! Optional binary framing for the S-RPC terminal byte stream.
//! The terminal must already be in raw mode and dedicated to the protocol.
use std::io::{self, Read, Write};

const CLIENT: &[u8; 8] = b"SRPCB1-C";
const SERVER: &[u8; 8] = b"SRPCB1-S";
pub const MAX_PAYLOAD: usize = 64 * 1024;

pub struct FrameSender<W> {
    writer: W,
    failed: bool,
}

pub struct FrameReceiver<R> {
    reader: R,
    payload: Vec<u8>,
    failed: bool,
}

/// Initiate binary framing after the remote program is ready to accept it.
pub fn connect<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
) -> io::Result<(FrameSender<W>, FrameReceiver<R>)> {
    exchange_marker(&mut writer, CLIENT)?;
    expect_marker(&mut reader, SERVER)?;
    Ok(frame_stream(reader, writer))
}

/// Accept binary framing on the remote program's raw terminal streams.
pub fn accept<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
) -> io::Result<(FrameSender<W>, FrameReceiver<R>)> {
    expect_marker(&mut reader, CLIENT)?;
    exchange_marker(&mut writer, SERVER)?;
    Ok(frame_stream(reader, writer))
}

fn expect_marker(reader: &mut impl Read, expected: &[u8; 8]) -> io::Result<()> {
    let mut marker = [0; 8];
    reader.read_exact(&mut marker)?;
    if &marker != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid S-RPC binary handshake",
        ));
    }
    Ok(())
}

fn exchange_marker(writer: &mut impl Write, marker: &[u8; 8]) -> io::Result<()> {
    writer.write_all(marker)?;
    writer.flush()
}

fn frame_stream<R, W>(reader: R, writer: W) -> (FrameSender<W>, FrameReceiver<R>) {
    (
        FrameSender {
            writer,
            failed: false,
        },
        FrameReceiver {
            reader,
            payload: Vec::new(),
            failed: false,
        },
    )
}

impl<W: Write> FrameSender<W> {
    /// Write and flush one frame. Success does not imply remote delivery.
    pub fn send_frame(&mut self, payload: &[u8]) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "frame writer failed",
            ));
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "S-RPC frame payload exceeds 65536 bytes",
            ));
        }
        let result = self
            .writer
            .write_all(&(payload.len() as u32).to_be_bytes())
            .and_then(|()| self.writer.write_all(payload))
            .and_then(|()| self.writer.flush());
        self.failed = result.is_err();
        result
    }
}

impl<R: Read> FrameReceiver<R> {
    /// Read one frame into a reusable buffer. None means EOF at a frame boundary.
    pub fn recv_frame(&mut self) -> io::Result<Option<&[u8]>> {
        self.recv_with_header(read_header)
    }

    fn recv_with_header(
        &mut self,
        start: impl FnOnce(&mut R, &mut [u8; 4]) -> io::Result<usize>,
    ) -> io::Result<Option<&[u8]>> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "frame reader failed",
            ));
        }
        let result = self.read_frame(start);
        self.failed = result.is_err();
        Ok(result?.then_some(self.payload.as_slice()))
    }

    fn read_frame(
        &mut self,
        start: impl FnOnce(&mut R, &mut [u8; 4]) -> io::Result<usize>,
    ) -> io::Result<bool> {
        let mut header = [0; 4];
        let count = start(&mut self.reader, &mut header)?;
        if count == 0 {
            return Ok(false);
        }
        self.reader.read_exact(&mut header[count..])?;
        let len = u32::from_be_bytes(header) as usize;
        if len > MAX_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "S-RPC frame payload exceeds 65536 bytes",
            ));
        }
        self.payload.resize(len, 0);
        self.reader.read_exact(&mut self.payload)?;
        Ok(true)
    }
}

fn read_header(reader: &mut impl Read, header: &mut [u8; 4]) -> io::Result<usize> {
    loop {
        match reader.read(header) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(unix)]
impl FrameReceiver<std::os::unix::net::UnixStream> {
    /// Wait at a frame boundary. Once bytes arrive, bound each remaining read.
    pub fn recv_frame_waiting(
        &mut self,
        partial_timeout: std::time::Duration,
    ) -> io::Result<Option<&[u8]>> {
        if partial_timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zero frame timeout",
            ));
        }
        self.recv_with_header(|reader, header| {
            reader.set_read_timeout(None)?;
            let result = read_header(reader, header);
            reader.set_read_timeout(Some(partial_timeout))?;
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, ErrorKind};

    #[test]
    fn binary_frames_preserve_boundaries_across_short_reads() -> io::Result<()> {
        struct ByteReader<R>(R);
        impl<R: Read> Read for ByteReader<R> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let count = buffer.len().min(1);
                self.0.read(&mut buffer[..count])
            }
        }

        let payload: Vec<u8> = (0..=255).cycle().take(MAX_PAYLOAD).collect();
        let mut wire = Vec::new();
        let (mut send, _) = connect(&SERVER[..], &mut wire)?;
        send.send_frame(&payload)?;
        send.send_frame(&[])?;
        send.send_frame(b"\0\r\n\xff")?;
        assert_eq!(&wire[..12], b"SRPCB1-C\0\x01\0\0");

        let mut reply = Vec::new();
        let (_, mut recv) = accept(ByteReader(Cursor::new(wire)), &mut reply)?;
        assert_eq!(reply, SERVER);
        assert_eq!(recv.recv_frame()?, Some(payload.as_slice()));
        assert_eq!(recv.recv_frame()?, Some(&[][..]));
        assert_eq!(recv.recv_frame()?, Some(&b"\0\r\n\xff"[..]));
        assert_eq!(recv.recv_frame()?, None);
        Ok(())
    }

    #[test]
    fn rejects_invalid_handshake_lengths_and_partial_frames() -> io::Result<()> {
        assert!(connect(&b"wrong-v1"[..], Vec::new()).is_err());
        let (mut send, _) = connect(&SERVER[..], Vec::new())?;
        assert_eq!(
            send.send_frame(&vec![0; MAX_PAYLOAD + 1])
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        send.send_frame(b"valid")?;

        for (bytes, expected) in [
            (&b"\x00\x01\x00\x01"[..], ErrorKind::InvalidData),
            (&b"\x00\x00"[..], ErrorKind::UnexpectedEof),
            (&b"\x00\x00\x00\x02a"[..], ErrorKind::UnexpectedEof),
        ] {
            let (_, mut recv) = accept(CLIENT.as_slice().chain(bytes), io::sink())?;
            assert_eq!(recv.recv_frame().unwrap_err().kind(), expected);
            assert_eq!(recv.recv_frame().unwrap_err().kind(), ErrorKind::BrokenPipe);
        }
        Ok(())
    }

    #[test]
    fn partial_write_disables_the_sender() -> io::Result<()> {
        let mut buffer = [0; 13];
        let (mut send, _) = connect(&SERVER[..], Cursor::new(&mut buffer[..]))?;
        assert_eq!(
            send.send_frame(b"ab").unwrap_err().kind(),
            ErrorKind::WriteZero
        );
        assert_eq!(
            send.send_frame(b"c").unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
        assert_eq!(&buffer, b"SRPCB1-C\0\0\0\x02a");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn idle_frame_boundary_can_wait_but_partial_frame_times_out() -> io::Result<()> {
        use std::{os::unix::net::UnixStream, thread, time::Duration};

        let (reader, mut peer) = UnixStream::pair()?;
        let partial_timeout = Duration::from_millis(40);
        reader.set_read_timeout(Some(partial_timeout))?;
        let (_, mut recv) = frame_stream(reader, io::sink());
        let background = thread::spawn(move || -> io::Result<()> {
            thread::sleep(Duration::from_millis(150));
            peer.write_all(b"\0\0\0\x02ok\0")?;
            thread::sleep(Duration::from_millis(200));
            Ok(())
        });
        assert_eq!(recv.recv_frame_waiting(partial_timeout)?, Some(&b"ok"[..]));
        let err = recv.recv_frame_waiting(partial_timeout).unwrap_err();
        assert!(matches!(
            err.kind(),
            ErrorKind::TimedOut | ErrorKind::WouldBlock
        ));
        assert_eq!(recv.recv_frame().unwrap_err().kind(), ErrorKind::BrokenPipe);
        background.join().unwrap()?;
        Ok(())
    }
}
