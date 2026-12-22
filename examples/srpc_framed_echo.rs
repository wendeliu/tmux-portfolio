//! Binary frame round-trip client and peer. See S-RPC.md for terminal setup.
#[path = "srpc/mod.rs"]
#[allow(dead_code)]
mod srpc;

use std::{io, time::Duration};

pub fn main() -> io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some("--listen".as_ref()) {
        let (mut send, mut recv) = srpc::framed::accept(io::stdin().lock(), io::stdout().lock())?;
        while let Some(payload) = recv.recv_frame()? {
            send.send_frame(payload)?;
        }
        return Ok(());
    }

    let (mut send, mut recv) = srpc::open_framed(Duration::from_secs(10))?;
    let mut payload = vec![0; srpc::framed::MAX_PAYLOAD];
    for seq in 0..128_u8 {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_add(seq);
        }
        // Queue multiple differently sized frames before reading any response.
        send.send_frame(b"\0\r\n\xff")?;
        send.send_frame(&[])?;
        send.send_frame(&payload)?;
        for expected in [&b"\0\r\n\xff"[..], &[][..], payload.as_slice()] {
            if recv.recv_frame_waiting(Duration::from_secs(10))? != Some(expected) {
                return Err(io::Error::other("S-RPC binary frame echo mismatch"));
            }
        }
    }
    Ok(())
}
