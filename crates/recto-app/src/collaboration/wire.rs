//! One authenticated session per socket. Every I/O or protocol error is terminal.
use super::{MAGIC, MAX_UPDATE_BYTES};
use snow::{Builder, StatelessTransportState};
use std::io::{Read, Write};
use std::sync::Arc;

const PROTOCOL: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const JOIN: &[u8] = concat!("join/", env!("CARGO_PKG_VERSION")).as_bytes();
const HOST: &[u8] = concat!("host/", env!("CARGO_PKG_VERSION")).as_bytes();
const VERSION_ERROR: &str = "Expected RECTO-LIVE-3. Use matching Recto builds on both computers.";
const AUTH_ERROR: &str =
    "Collaboration authentication failed. Check the invitation and matching builds.";
const TAG: usize = 16;
const MAX_FRAME: usize = u16::MAX as usize;
const MAX_PLAIN: usize = MAX_FRAME - TAG;
const HEADER: usize = 8 + 4;

fn write_packet(out: &mut impl Write, bytes: &[u8]) -> Result<(), String> {
    let len = u16::try_from(bytes.len()).map_err(|_| "Oversized encrypted record.")?;
    if bytes.len() < TAG {
        return Err("Invalid encrypted record length.".into());
    }
    out.write_all(&len.to_be_bytes())
        .and_then(|_| out.write_all(bytes))
        .map_err(|e| e.to_string())
}

fn read_packet<'a>(input: &mut impl Read, buf: &'a mut [u8]) -> Result<&'a [u8], String> {
    let mut size = [0; 2];
    input
        .read_exact(&mut size)
        .map_err(|_| "Missing or truncated record length.")?;
    let len = u16::from_be_bytes(size) as usize;
    if !(TAG..=buf.len()).contains(&len) {
        return Err("Invalid encrypted record length.".into());
    }
    input
        .read_exact(&mut buf[..len])
        .map_err(|_| "Truncated encrypted record.")?;
    Ok(&buf[..len])
}

pub(super) fn handshake(
    stream: &mut (impl Read + Write),
    host: bool,
    key: &[u8; 32],
) -> Result<(Sender, Receiver), String> {
    // Bind the public version banner to the handshake transcript.
    let mut banner = [0; MAGIC.len()];
    if !host {
        stream.write_all(MAGIC).map_err(|e| e.to_string())?;
    }
    stream.read_exact(&mut banner).map_err(|_| VERSION_ERROR)?;
    if banner != MAGIC {
        return Err(VERSION_ERROR.into());
    }
    if host {
        stream.write_all(MAGIC).map_err(|e| e.to_string())?;
    }
    let builder = Builder::new(PROTOCOL.parse().map_err(|_| AUTH_ERROR)?)
        .prologue(MAGIC)
        .and_then(|b| b.psk(0, key))
        .map_err(|_| AUTH_ERROR)?;
    let mut noise = if host {
        builder.build_responder()
    } else {
        builder.build_initiator()
    }
    .map_err(|_| AUTH_ERROR)?;

    // NNpsk0 sends one ephemeral public key and an authenticated role in each direction.
    // The host verifies the first payload before producing any Noise response.
    let mut packet = [0; 32 + TAG + JOIN.len()];
    let mut payload = [0; JOIN.len()];
    for (sending, role) in [(!host, JOIN), (host, HOST)] {
        if sending {
            let n = noise
                .write_message(role, &mut packet)
                .map_err(|_| AUTH_ERROR)?;
            write_packet(stream, &packet[..n])?;
        } else {
            let incoming = read_packet(stream, &mut packet)?;
            let n = noise
                .read_message(incoming, &mut payload)
                .map_err(|_| AUTH_ERROR)?;
            if &payload[..n] != role {
                return Err(AUTH_ERROR.into());
            }
        }
    }
    if !noise.is_handshake_finished() {
        return Err(AUTH_ERROR.into());
    }
    let state = Arc::new(
        noise
            .into_stateless_transport_mode()
            .map_err(|_| AUTH_ERROR)?,
    );
    Ok((
        Sender {
            state: state.clone(),
            nonce: Nonce(0),
            packet: vec![0; MAX_FRAME],
        },
        Receiver {
            state,
            nonce: Nonce(0),
            packet: vec![0; MAX_FRAME],
            plain: vec![0; MAX_PLAIN],
        },
    ))
}

// Each direction has a single owner. Reserve a nonce before use, even on failure.
// Neither half locks the other across a blocking read or write.
struct Nonce(u64);

impl Nonce {
    fn take(&mut self) -> Result<u64, String> {
        let current = self.0;
        self.0 = current
            .checked_add(1)
            .ok_or("Encrypted session nonce exhausted.")?;
        Ok(current)
    }
}

pub(super) struct Sender {
    state: Arc<StatelessTransportState>,
    nonce: Nonce,
    packet: Vec<u8>,
}

impl Sender {
    fn record(&mut self, out: &mut impl Write, plain: &[u8]) -> Result<(), String> {
        let n = self
            .state
            .write_message(self.nonce.take()?, plain, &mut self.packet)
            .map_err(|_| "Could not encrypt collaboration record.")?;
        write_packet(out, &self.packet[..n])
    }

    pub(super) fn update(
        &mut self,
        out: &mut impl Write,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<(), String> {
        if !(1..=MAX_UPDATE_BYTES).contains(&bytes.len()) {
            return Err("Shared updates must be between one byte and 128 MiB.".into());
        }
        let (start, rest) = bytes.split_at(bytes.len().min(MAX_PLAIN - HEADER));
        let mut first = Vec::with_capacity(HEADER + start.len());
        first.extend_from_slice(&sequence.to_be_bytes());
        first.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        first.extend_from_slice(start);
        self.record(out, &first)?;
        for chunk in rest.chunks(MAX_PLAIN) {
            self.record(out, chunk)?;
        }
        Ok(())
    }
}

pub(super) struct Receiver {
    state: Arc<StatelessTransportState>,
    nonce: Nonce,
    packet: Vec<u8>,
    plain: Vec<u8>,
}

impl Receiver {
    fn record(&mut self, input: &mut impl Read) -> Result<&[u8], String> {
        let packet = read_packet(input, &mut self.packet)?;
        let n = self
            .state
            .read_message(self.nonce.take()?, packet, &mut self.plain)
            .map_err(|_| "Encrypted record authentication failed.")?;
        if n == 0 {
            return Err("Empty encrypted chunk.".into());
        }
        Ok(&self.plain[..n])
    }

    pub(super) fn update(
        &mut self,
        input: &mut impl Read,
        expected: u64,
    ) -> Result<Vec<u8>, String> {
        let (seq, rest) = self
            .record(input)?
            .split_first_chunk::<8>()
            .ok_or("Missing update sequence.")?;
        if u64::from_be_bytes(*seq) != expected {
            return Err("Stale or out-of-order collaboration update.".into());
        }
        let (size, start) = rest
            .split_first_chunk::<4>()
            .ok_or("Missing update length.")?;
        let total = u32::from_be_bytes(*size) as usize;
        if !(1..=MAX_UPDATE_BYTES).contains(&total) || start.is_empty() || start.len() > total {
            return Err("Invalid shared update length.".into());
        }
        // Grow only as authenticated bytes arrive, never from the claimed size alone.
        let mut update = start.to_vec();
        while update.len() < total {
            let chunk = self.record(input)?;
            if chunk.len() > total - update.len() {
                return Err("Encrypted chunk exceeds shared update length.".into());
            }
            update.extend_from_slice(chunk);
        }
        Ok(update)
    }
}

#[cfg(test)]
mod tests;
