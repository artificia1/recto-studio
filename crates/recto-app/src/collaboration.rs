mod wire;

use std::net::{Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
    Arc,
};
use std::time::{Duration, Instant};

use recto_core::collab::CollaborativeDocument;
use recto_core::model::types::ProjectState;
use recto_layout::fonts::FontManager;

use crate::font_bridge::SystemFontBlobs;
use crate::studio::{PreparedPublication, StudioSnapshot};

pub(crate) type Revision = (u64, u64);
const MAGIC: &[u8] = b"RECTO-LIVE-3";
const MAX_UPDATE_BYTES: usize = 128 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(30);

fn random_hex<const N: usize>() -> Result<String, String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

// Editor IDs can appear in saved objects. Never derive one from an invitation.
pub(crate) fn editor_id() -> Result<String, String> {
    random_hex::<16>()
}

pub(crate) fn invitation() -> Result<String, String> {
    random_hex::<32>()
}

pub(crate) fn parse_invitation(value: &str) -> Result<[u8; 32], String> {
    const INVALID: &str = "Enter a 64-character hexadecimal invitation key.";
    let hex = value.trim();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| INVALID)?;
    }
    Ok(key)
}

pub(crate) fn trusted_address(value: &str) -> Result<SocketAddrV4, String> {
    let address: SocketAddrV4 = value
        .trim()
        .parse()
        .map_err(|_| "Enter an IPv4 address and port, such as 192.168.1.20:45782.")?;
    let ip = *address.ip();
    if !(ip.is_private() || ip.is_loopback()) || address.port() == 0 {
        return Err("Use a private local-network or loopback address.".into());
    }
    Ok(address)
}

// The snapshot is moved once into the worker, not queued repeatedly.
#[allow(clippy::large_enum_variant)]
pub(crate) enum SessionMode {
    Host {
        address: SocketAddrV4,
        key: [u8; 32],
        snapshot: StudioSnapshot,
    },
    Join {
        protect_local: bool,
        address: SocketAddrV4,
        key: [u8; 32],
    },
}

pub(crate) enum Command {
    Publish {
        revision: Revision,
        snapshot: StudioSnapshot,
        accepted: Option<u64>,
    },
}

// A prepared publication is transferred once and consumed by the UI.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Event {
    Listening,
    Connected,
    Publication {
        revision: Revision,
        serial: u64,
        publication: PreparedPublication,
        joining: bool,
    },
    Error(String),
}

pub(crate) struct LiveSession {
    pub commands: SyncSender<Command>,
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl LiveSession {
    pub fn start(
        mode: SessionMode,
        local: StudioSnapshot,
        revision: Revision,
        fonts: Arc<FontManager>,
        system: SystemFontBlobs,
        ctx: egui::Context,
    ) -> Result<Self, String> {
        let (commands, input) = mpsc::sync_channel(1);
        let (output, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let redraw = ctx.clone();
        std::thread::Builder::new()
            .name("recto-live-session".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let result = run_session(
                    mode,
                    local.into_project(),
                    revision,
                    fonts,
                    system,
                    input,
                    &output,
                    &worker_stop,
                    &redraw,
                );
                if let Err(error) = result {
                    let _ = output.send(Event::Error(error));
                }
                redraw.request_repaint();
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            commands,
            events,
            stop,
        })
    }

    pub fn publish(&self, command: Command) -> Result<bool, String> {
        match self.commands.try_send(command) {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => Ok(false),
            Err(TrySendError::Disconnected(_)) => Err("The collaboration session ended.".into()),
        }
    }
}

fn connect(
    mode: SessionMode,
    stop: &AtomicBool,
    output: &mpsc::Sender<Event>,
    ctx: &egui::Context,
) -> Result<
    (
        TcpStream,
        Option<StudioSnapshot>,
        wire::Sender,
        wire::Receiver,
    ),
    String,
> {
    let address = match &mode {
        SessionMode::Host { address, .. } | SessionMode::Join { address, .. } => address,
    };
    trusted_address(&address.to_string())?;
    let (mut stream, initial, key) = match mode {
        SessionMode::Host {
            address,
            key,
            snapshot,
        } => {
            let listener = TcpListener::bind(address).map_err(|error| error.to_string())?;
            listener
                .set_nonblocking(true)
                .map_err(|error| error.to_string())?;
            let _ = output.send(Event::Listening);
            ctx.request_repaint();
            let deadline = Instant::now() + Duration::from_secs(120);
            let stream = loop {
                if Instant::now() >= deadline {
                    return Err("Invitation timed out after two minutes.".into());
                }
                if stop.load(Ordering::Relaxed) {
                    return Err("Session closed.".into());
                }
                match listener.accept() {
                    Ok((stream, SocketAddr::V4(peer)))
                        if peer.ip().is_private() || peer.ip().is_loopback() =>
                    {
                        break stream
                    }
                    Ok((stream, _)) => {
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(POLL_INTERVAL)
                    }
                    Err(error) => return Err(error.to_string()),
                }
            };
            (stream, Some(snapshot), key)
        }
        SessionMode::Join { address, key, .. } => {
            let stream =
                TcpStream::connect_timeout(&SocketAddr::V4(address), Duration::from_secs(5))
                    .map_err(|error| error.to_string())?;
            (stream, None, key)
        }
    };
    // Windows can inherit nonblocking mode from the listening socket. The
    // dedicated reader relies on blocking, length-delimited reads.
    stream
        .set_nonblocking(false)
        .map_err(|error| error.to_string())?;
    stream
        .set_nodelay(true)
        .map_err(|error| error.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(15)))
        .map_err(|error| error.to_string())?;
    let (tx, rx) = wire::handshake(&mut stream, initial.is_some(), &key)?;
    stream
        .set_read_timeout(None)
        .map_err(|error| error.to_string())?;
    Ok((stream, initial, tx, rx))
}

struct Connection(TcpStream);

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_session(
    mode: SessionMode,
    mut local_state: ProjectState,
    mut revision: Revision,
    fonts: Arc<FontManager>,
    system: SystemFontBlobs,
    commands: Receiver<Command>,
    output: &mpsc::Sender<Event>,
    stop: &AtomicBool,
    ctx: &egui::Context,
) -> Result<(), String> {
    let protect_local = matches!(
        &mode,
        SessionMode::Join {
            protect_local: true,
            ..
        }
    );
    let (stream, initial, mut tx, mut rx) = connect(mode, stop, output, ctx)?;
    let mut connection = Connection(stream);
    let joining = initial.is_none();
    let merged = if let Some(snapshot) = initial {
        local_state = snapshot.into_project();
        let doc = CollaborativeDocument::new(&local_state)
            .map_err(|error| format!("Preparing shared publication: {error}"))?;
        tx.update(&mut connection.0, 0, &doc.encode_full_state())
            .map_err(|error| format!("Sending initial publication: {error}"))?;
        doc
    } else {
        connection
            .0
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|error| error.to_string())?;
        let bytes = rx
            .update(&mut connection.0, 0)
            .map_err(|error| format!("Reading initial publication: {error}"))?;
        connection
            .0
            .set_read_timeout(None)
            .map_err(|error| error.to_string())?;
        let remote = CollaborativeDocument::from_update(&bytes)?;
        if protect_local && !remote.matches_publication(&local_state)? {
            return Err("Reconnect stopped. The host copy differs. Host your saved copy or join from a blank document.".into());
        }
        remote
    };
    let mut local = CollaborativeDocument::from_update(&merged.encode_full_state())?;
    let (network_tx, network_rx) = mpsc::sync_channel(4);
    let (failure_tx, failure_rx) = mpsc::channel();
    let mut reader = connection
        .0
        .try_clone()
        .map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("recto-live-reader".into())
        .spawn(move || {
            for expected in 1..=u64::MAX {
                match rx.update(&mut reader, expected) {
                    Ok(update) => {
                        if network_tx.send(update).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        // Preserve the cause before interrupting a concurrent socket write.
                        let _ = failure_tx.send(format!("Reading peer update: {error}"));
                        let _ = reader.shutdown(Shutdown::Both);
                        break;
                    }
                }
            }
        })
        .map_err(|error| error.to_string())?;

    let mut sent = 0u64;
    let mut serial = 0;
    let mut candidate: Option<(u64, Vec<u8>)> = None;
    let mut changed = joining;
    let mut first_join = joining;
    let _ = output.send(Event::Connected);
    ctx.request_repaint();
    while !stop.load(Ordering::Relaxed) {
        match commands.recv_timeout(POLL_INTERVAL) {
            Ok(Command::Publish {
                revision: next_revision,
                snapshot,
                accepted,
            }) => {
                if next_revision < revision
                    || accepted.is_some_and(|n| candidate.as_ref().map(|c| c.0) != Some(n))
                {
                    return Err("Stale editor acknowledgement.".into());
                }
                if first_join && accepted.is_none() {
                    return Err("The local publication changed during join.".into());
                }
                let mut adopted = false;
                if let Some((number, bytes)) = candidate.take() {
                    if accepted == Some(number) {
                        local = CollaborativeDocument::from_update(&bytes)?;
                        first_join = false;
                        adopted = true;
                    } else {
                        changed = true;
                    }
                }
                let next = snapshot.into_project();
                if !adopted {
                    let old_vector = local.state_vector();
                    let before = local.encode_diff(&old_vector)?;
                    local.apply_local_state(&next)?;
                    let delta = local.encode_diff(&old_vector)?;
                    if delta != before {
                        merged.apply_update(&delta)?;
                        sent = sent.checked_add(1).ok_or("Session sequence exhausted.")?;
                        tx.update(&mut connection.0, sent, &delta)
                            .map_err(|error| failure_rx.try_recv().unwrap_or(error))?;
                    }
                }
                local_state = next;
                revision = next_revision;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Ok(error) = failure_rx.try_recv() {
            return Err(error);
        }
        while let Ok(update) = network_rx.try_recv() {
            merged.apply_update(&update)?;
            changed = true;
        }
        if changed && candidate.is_none() {
            let state = merged
                .materialize(&local_state)
                .map_err(|error| format!("Shared publication validation: {error}"))?;
            let publication = PreparedPublication::prepare_shared(state, &fonts, &system);
            serial += 1;
            candidate = Some((serial, merged.encode_full_state()));
            output
                .send(Event::Publication {
                    revision,
                    serial,
                    publication,
                    joining: first_join,
                })
                .map_err(|_| "The editor closed.".to_string())?;
            ctx.request_repaint();
            changed = false;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations_only_accept_private_addresses() {
        for value in [
            "169.254.1.1:45782",
            "127.0.0.1:0",
            "[::1]:45782",
            "224.0.0.1:80",
            "100.64.0.1:445",
        ] {
            assert!(trusted_address(value).is_err());
        }
        assert!(trusted_address("127.0.0.1:45782").is_ok());
        assert!(trusted_address("192.168.1.20:45782").is_ok());
        assert!(trusted_address("8.8.8.8:45782").is_err());
        assert!(trusted_address("0.0.0.0:45782").is_err());
        assert!(invitation().unwrap() != invitation().unwrap());
    }

    #[test]
    fn invitations_are_strict_and_errors_do_not_disclose_input() {
        let text = invitation().unwrap();
        assert!(
            text.len() == 64
                && text
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        let decoded = parse_invitation(&text).unwrap();
        assert!(parse_invitation(&format!(" \t{}\n", text.to_uppercase())).unwrap() == decoded);
        assert!(parse_invitation(&"01".repeat(32)).unwrap() == [1; 32]);
        for invalid in [
            String::new(),
            text[..63].into(),
            format!("{text}a"),
            format!("{}g", &text[..63]),
            format!("{}é", &text[..62]),
            format!("{} {}", &text[..31], &text[32..]),
        ] {
            assert!(
                matches!(parse_invitation(&invalid), Err(msg) if msg == "Enter a 64-character hexadecimal invitation key.")
            );
        }
    }

    #[test]
    fn two_editors_exchange_live_changes_over_loopback() {
        use crate::studio::StudioSession;
        use std::net::Ipv4Addr;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = match listener.local_addr().unwrap() {
            SocketAddr::V4(address) => address,
            _ => unreachable!(),
        };
        drop(listener);
        let key = parse_invitation(&invitation().unwrap()).unwrap();
        let mut host = StudioSession::default();
        let mut guest = StudioSession::default();
        let ctx = egui::Context::default();
        let snapshot = host.snapshot_for_editor_save();
        let host_live = LiveSession::start(
            SessionMode::Host {
                address,
                key,
                snapshot: snapshot.clone(),
            },
            snapshot,
            host.document_revision(),
            host.fonts.clone(),
            host.system_fonts.clone(),
            ctx.clone(),
        )
        .unwrap();
        assert!(matches!(
            host_live
                .events
                .recv_timeout(Duration::from_secs(10))
                .unwrap(),
            Event::Listening
        ));
        let guest_snapshot = guest.snapshot_for_editor_save();
        let guest_live = LiveSession::start(
            SessionMode::Join {
                address,
                key,
                protect_local: false,
            },
            guest_snapshot,
            guest.document_revision(),
            guest.fonts.clone(),
            guest.system_fonts.clone(),
            ctx,
        )
        .unwrap();

        let apply = |live: &LiveSession, session: &mut StudioSession| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                match live
                    .events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap()
                {
                    Event::Publication {
                        revision,
                        serial,
                        publication,
                        joining,
                    } => {
                        assert_eq!(revision, session.document_revision());
                        session.apply_shared_publication(publication, joining);
                        let snapshot = session.snapshot_for_editor_save();
                        assert!(live
                            .publish(Command::Publish {
                                revision: session.document_revision(),
                                snapshot,
                                accepted: Some(serial)
                            })
                            .unwrap());
                        return;
                    }
                    Event::Error(error) => panic!("{error}"),
                    _ => {}
                }
            }
        };
        apply(&guest_live, &mut guest);
        host.state.settings.title = "Live editorial session".into();
        host.commit_title_edit();
        let snapshot = host.snapshot_for_editor_save();
        assert!(host_live
            .publish(Command::Publish {
                revision: host.document_revision(),
                snapshot,
                accepted: None,
            })
            .unwrap());
        apply(&guest_live, &mut guest);
        assert_eq!(guest.state.settings.title, "Live editorial session");
        guest.state.settings.title = "Guest revision".into();
        guest.commit_title_edit();
        let snapshot = guest.snapshot_for_editor_save();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !guest_live
            .publish(Command::Publish {
                revision: guest.document_revision(),
                snapshot: snapshot.clone(),
                accepted: None,
            })
            .unwrap()
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(POLL_INTERVAL);
        }
        apply(&host_live, &mut host);
        assert_eq!(host.state.settings.title, "Guest revision");
    }
}

#[cfg(test)]
pub(crate) mod test_host {
    use super::*;

    use std::io::{Read, Write};

    pub enum Fault {
        WrongKey,
        Tamper,
        Truncate,
        OldBanner,
        UnknownBanner,
        WrongRole,
        WrongPrologue,
    }

    impl Fault {
        pub fn expected(&self) -> &'static str {
            match self {
                Self::OldBanner | Self::UnknownBanner => "matching Recto builds",
                Self::Truncate => "Truncated encrypted record",
                _ => "authentication failed",
            }
        }

        // Exercise the real listening worker with an independent initiator.
        pub fn try_join(&self, address: &str, invitation: &str) {
            let mut socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let banner: &[u8] = match self {
                Self::OldBanner => b"RECTO-LIVE-2",
                Self::UnknownBanner => b"RECTO-LIVE-X",
                _ => MAGIC,
            };
            socket.write_all(banner).unwrap();
            if banner == MAGIC {
                let mut response = [0; MAGIC.len()];
                socket.read_exact(&mut response).unwrap();
                assert_eq!(response, MAGIC);
                let mut key = parse_invitation(invitation).unwrap();
                if matches!(self, Self::WrongKey) {
                    key[0] ^= 1;
                }
                let prologue = if matches!(self, Self::WrongPrologue) {
                    b"RECTO-LIVE-2"
                } else {
                    MAGIC
                };
                let mut peer =
                    snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s".parse().unwrap())
                        .prologue(prologue)
                        .unwrap()
                        .psk(0, &key)
                        .unwrap()
                        .build_initiator()
                        .unwrap();
                let role = if matches!(self, Self::WrongRole) {
                    b"".as_slice()
                } else {
                    concat!("join/", env!("CARGO_PKG_VERSION")).as_bytes()
                };
                let mut message = [0; 128];
                let n = peer.write_message(role, &mut message).unwrap();
                if matches!(self, Self::Tamper) {
                    message[n - 1] ^= 1;
                }
                socket.write_all(&(n as u16).to_be_bytes()).unwrap();
                let end = if matches!(self, Self::Truncate) {
                    n - 1
                } else {
                    n
                };
                socket.write_all(&message[..end]).unwrap();
                if end < n {
                    socket.shutdown(Shutdown::Write).unwrap();
                }
            }
            // No Noise response, plaintext fallback or publication after rejection.
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        }
    }

    pub struct Host {
        socket: TcpStream,
        sender: wire::Sender,
        snapshot: Vec<u8>,
        first: Vec<u8>,
    }

    impl Host {
        pub fn accept(listener: TcpListener, key: &str, state: &ProjectState) -> Self {
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(POLL_INTERVAL)
                    }
                    Err(e) => panic!("loopback accept failed {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut sender, _) =
                wire::handshake(&mut socket, true, &parse_invitation(key).unwrap()).unwrap();
            let snapshot = CollaborativeDocument::new(state)
                .unwrap()
                .encode_full_state();
            let mut first = Vec::new();
            sender.update(&mut first, 0, &snapshot).unwrap();
            socket.write_all(&first).unwrap();
            Self {
                socket,
                sender,
                snapshot,
                first,
            }
        }

        pub fn send_snapshot(&mut self, sequence: u64) {
            self.sender
                .update(&mut self.socket, sequence, &self.snapshot)
                .unwrap();
        }

        pub fn replay_record(&mut self) {
            self.socket.write_all(&self.first).unwrap();
        }

        pub fn tamper_record(&mut self) {
            let mut bytes = Vec::new();
            self.sender.update(&mut bytes, 1, &self.snapshot).unwrap();
            bytes[2] ^= 1;
            self.socket.write_all(&bytes).unwrap();
        }
    }
}
