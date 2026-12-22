use super::*;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

struct Peer {
    socket: TcpStream,
    send: Sender,
    recv: Receiver,
}

fn peers() -> (Peer, Peer) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let key = [42; 32];
    let open = move |mut socket: TcpStream, host| {
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (send, recv) = handshake(&mut socket, host, &key).unwrap();
        Peer { socket, send, recv }
    };
    let join = std::thread::spawn(move || open(TcpStream::connect(addr).unwrap(), false));
    let host = open(listener.accept().unwrap().0, true);
    (host, join.join().unwrap())
}

#[test]
fn multichunk_snapshot_and_bidirectional_updates_over_loopback() {
    let (host, guest) = peers();
    let bytes: Vec<_> = (0..197_123).map(|i| (i % 251) as u8).collect();
    let exchange = |mut peer: Peer, hosting: bool, data: &[u8]| {
        if hosting {
            peer.send.update(&mut peer.socket, 0, data).unwrap();
        } else {
            assert!(peer.recv.update(&mut peer.socket, 0).unwrap() == data);
        }
        let mut reader = peer.socket.try_clone().unwrap();
        let read = std::thread::spawn(move || peer.recv.update(&mut reader, 1).unwrap());
        peer.send.update(&mut peer.socket, 1, data).unwrap();
        read.join().unwrap()
    };
    std::thread::scope(|scope| {
        let reply = scope.spawn(|| exchange(guest, false, &bytes));
        assert!(exchange(host, true, &bytes) == bytes);
        assert!(reply.join().unwrap() == bytes);
    });
}

#[test]
fn nonce_exhaustion_fails_before_wrap_in_both_directions() {
    let (mut host, mut guest) = peers();
    host.send.nonce.0 = u64::MAX - 1;
    guest.recv.nonce.0 = u64::MAX - 1;
    let mut packet = vec![];
    host.send.update(&mut packet, 1, b"last").unwrap();
    assert_eq!(
        guest.recv.update(&mut packet.as_slice(), 1).unwrap(),
        b"last"
    );
    let mut sink = vec![];
    assert!(host
        .send
        .update(&mut sink, 2, b"never")
        .unwrap_err()
        .contains("exhausted"));
    assert!(sink.is_empty());
    assert!(guest
        .recv
        .update(&mut packet.as_slice(), 2)
        .unwrap_err()
        .contains("exhausted"));
}

#[test]
fn frame_bounds_and_authenticated_lengths_are_enforced() {
    let mut sink = vec![];
    assert!(write_packet(&mut sink, &vec![0; MAX_FRAME + 1]).is_err());
    assert!(sink.is_empty());
    for len in [0u16, 1, 15, 65] {
        let data = len.to_be_bytes();
        assert!(read_packet(&mut data.as_slice(), &mut [0; 64])
            .unwrap_err()
            .contains("length"));
    }
    let (mut host, mut guest) = peers();
    assert!(host.send.update(&mut sink, 0, &[]).is_err());
    for (size, first, next) in [
        (0, &b"x"[..], None),
        (MAX_UPDATE_BYTES as u32 + 1, b"x", None),
        (u32::MAX, b"x", None),
        (1, b"xy", None),
        (2, b"x", Some(&b"yz"[..])),
        (2, b"x", Some(b"")),
        (1, b"", None),
    ] {
        let mut packet = Vec::new();
        let plain = [&0u64.to_be_bytes()[..], &size.to_be_bytes(), first].concat();
        host.send.record(&mut packet, &plain).unwrap();
        if let Some(chunk) = next {
            host.send.record(&mut packet, chunk).unwrap();
        }
        let err = guest.recv.update(&mut packet.as_slice(), 0).unwrap_err();
        assert!(err.contains("length") || err.contains("Empty"), "{err}");
    }
}

#[test]
fn truncated_records_and_corrupt_continuations_never_return_partial_data() {
    for cut in [1, MAX_FRAME, MAX_FRAME + 2, MAX_FRAME + 3, usize::MAX] {
        let (mut host, mut guest) = peers();
        let mut bytes = vec![];
        host.send.update(&mut bytes, 0, &vec![7; 160_000]).unwrap();
        if cut == usize::MAX {
            *bytes.last_mut().unwrap() ^= 1;
        } else {
            bytes.truncate(cut);
        }
        let err = guest.recv.update(&mut bytes.as_slice(), 0).unwrap_err();
        assert!(err.to_lowercase().contains(if cut == usize::MAX {
            "authentication"
        } else {
            "truncated"
        }));
    }
}

#[test]
fn join_refuses_legacy_or_unknown_host_before_sending_noise() {
    for banner in [b"RECTO-LIVE-2", b"RECTO-LIVE-X"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut guest = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut host, _) = listener.accept().unwrap();
        host.write_all(banner).unwrap();
        assert!(matches!(handshake(&mut guest, false, &[1; 32]), Err(msg) if msg == VERSION_ERROR));
        drop(guest);
        let mut sent = Vec::new();
        host.read_to_end(&mut sent).unwrap();
        assert!(sent == MAGIC);
    }
}
