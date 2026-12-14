use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
    Arc,
};
use std::time::Duration;

use recto_core::collab::CollaborativeDocument;
use recto_core::model::types::ProjectState;
use recto_layout::fonts::FontManager;

use crate::font_bridge::SystemFontBlobs;
use crate::studio::{PreparedPublication, StudioSnapshot};

const MAGIC: &[u8] = b"RECTO-LIVE-1";
const MAX_UPDATE_BYTES: usize = 128 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(30);

pub(crate) fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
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

fn write_update(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_UPDATE_BYTES {
        return Err("Shared update exceeds the 128 MiB session limit.".into());
    }
    stream
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .and_then(|_| stream.write_all(bytes))
        .map_err(|error| error.to_string())
}

fn read_update(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut header = [0; 4];
    stream
        .read_exact(&mut header)
        .map_err(|error| error.to_string())?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_UPDATE_BYTES {
        return Err("Invalid shared update length.".into());
    }
    let mut update = vec![0; length];
    stream
        .read_exact(&mut update)
        .map_err(|error| error.to_string())?;
    Ok(update)
}

// The snapshot is moved once into the worker, not queued repeatedly.
#[allow(clippy::large_enum_variant)]
pub(crate) enum SessionMode {
    Host {
        address: SocketAddrV4,
        token: String,
        snapshot: StudioSnapshot,
    },
    Join {
        address: SocketAddrV4,
        token: String,
    },
}

pub(crate) enum Command {
    Publish {
        revision: u64,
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
        revision: u64,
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
        revision: u64,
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
                    #[cfg(test)]
                    eprintln!("Collaboration worker: {error}");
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
) -> Result<(TcpStream, Option<StudioSnapshot>), String> {
    let (mut stream, initial, token) = match mode {
        SessionMode::Host {
            address,
            token,
            snapshot,
        } => {
            let listener = TcpListener::bind(address).map_err(|error| error.to_string())?;
            listener
                .set_nonblocking(true)
                .map_err(|error| error.to_string())?;
            let _ = output.send(Event::Listening);
            ctx.request_repaint();
            let stream = loop {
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
            (stream, Some(snapshot), token)
        }
        SessionMode::Join { address, token } => {
            let stream =
                TcpStream::connect_timeout(&SocketAddr::V4(address), Duration::from_secs(5))
                    .map_err(|error| error.to_string())?;
            (stream, None, token)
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
    let mut proof = MAGIC.to_vec();
    proof.extend_from_slice(token.as_bytes());
    if initial.is_some() {
        let mut received = vec![0; proof.len()];
        stream
            .read_exact(&mut received)
            .map_err(|error| error.to_string())?;
        if received != proof {
            return Err("Invalid invitation code.".into());
        }
        stream.write_all(MAGIC).map_err(|error| error.to_string())?;
    } else {
        stream
            .write_all(&proof)
            .map_err(|error| error.to_string())?;
        let mut response = vec![0; MAGIC.len()];
        stream
            .read_exact(&mut response)
            .map_err(|error| error.to_string())?;
        if response != MAGIC {
            return Err("Invalid session response.".into());
        }
    }
    stream
        .set_read_timeout(None)
        .map_err(|error| error.to_string())?;
    Ok((stream, initial))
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
    mut revision: u64,
    fonts: Arc<FontManager>,
    system: SystemFontBlobs,
    commands: Receiver<Command>,
    output: &mpsc::Sender<Event>,
    stop: &AtomicBool,
    ctx: &egui::Context,
) -> Result<(), String> {
    let (stream, initial) = connect(mode, stop, output, ctx)?;
    let mut connection = Connection(stream);
    let joining = initial.is_none();
    let merged = if let Some(snapshot) = initial {
        local_state = snapshot.into_project();
        let doc = CollaborativeDocument::new(&local_state)
            .map_err(|error| format!("Preparing shared publication: {error}"))?;
        write_update(&mut connection.0, &doc.encode_full_state())
            .map_err(|error| format!("Sending initial publication: {error}"))?;
        doc
    } else {
        connection
            .0
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|error| error.to_string())?;
        let bytes = read_update(&mut connection.0)
            .map_err(|error| format!("Reading initial publication: {error}"))?;
        connection
            .0
            .set_read_timeout(None)
            .map_err(|error| error.to_string())?;
        CollaborativeDocument::from_update(&bytes)?
    };
    let mut local = CollaborativeDocument::from_update(&merged.encode_full_state())?;
    let (network_tx, network_rx) = mpsc::sync_channel(4);
    let mut reader = connection
        .0
        .try_clone()
        .map_err(|error| error.to_string())?;
    std::thread::Builder::new()
        .name("recto-live-reader".into())
        .spawn(move || loop {
            let message = read_update(&mut reader);
            let ended = message.is_err();
            if network_tx.send(message).is_err() || ended {
                break;
            }
        })
        .map_err(|error| error.to_string())?;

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
                        write_update(&mut connection.0, &delta)?;
                    }
                }
                local_state = next;
                revision = next_revision;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(message) = network_rx.try_recv() {
            let update = message.map_err(|error| format!("Reading peer update: {error}"))?;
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
        assert!(trusted_address("127.0.0.1:45782").is_ok());
        assert!(trusted_address("192.168.1.20:45782").is_ok());
        assert!(trusted_address("8.8.8.8:45782").is_err());
        assert!(trusted_address("0.0.0.0:45782").is_err());
        assert_ne!(random_id().unwrap(), random_id().unwrap());
    }

    #[test]
    fn two_editors_exchange_live_changes_over_loopback() {
        use crate::studio::StudioSession;
        use std::net::Ipv4Addr;
        use std::time::Instant;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = match listener.local_addr().unwrap() {
            SocketAddr::V4(address) => address,
            _ => unreachable!(),
        };
        drop(listener);
        let token = random_id().unwrap();
        let mut host = StudioSession::default();
        let mut guest = StudioSession::default();
        let ctx = egui::Context::default();
        let snapshot = host.snapshot_for_editor_save();
        let host_live = LiveSession::start(
            SessionMode::Host {
                address,
                token: token.clone(),
                snapshot: snapshot.clone(),
            },
            snapshot,
            host.canvas_revision,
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
            SessionMode::Join { address, token },
            guest_snapshot,
            guest.canvas_revision,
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
                        assert_eq!(revision, session.canvas_revision);
                        session.apply_shared_publication(publication, joining);
                        let snapshot = session.snapshot_for_editor_save();
                        assert!(live
                            .publish(Command::Publish {
                                revision: session.canvas_revision,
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
                revision: host.canvas_revision,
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
                revision: guest.canvas_revision,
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
