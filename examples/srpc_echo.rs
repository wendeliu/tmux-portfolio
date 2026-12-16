//! Run only against an isolated raw echo process. See S-RPC.md.
#[path = "srpc/mod.rs"]
#[allow(dead_code)]
mod srpc;
use std::{io, time::Duration};

pub fn main() -> io::Result<()> {
    let (mut tx, mut rx) = srpc::open(Duration::from_secs(10))?;
    tx.send(b"\n")?;
    let mut ready = [0; 11];
    rx.recv(&mut ready)?;
    if &ready != b"SRPC-READY\n" {
        return Err(io::Error::other("raw echo handshake failed"));
    }
    let mut sent = vec![0; 65536];
    let mut received = vec![0; sent.len()];
    for seq in 0..128_u8 {
        for (i, byte) in sent.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_add(seq);
        }
        tx.send(&sent)?;
        rx.recv(&mut received)?;
        if sent != received {
            return Err(io::Error::other("echo mismatch"));
        }
    }
    Ok(())
}
