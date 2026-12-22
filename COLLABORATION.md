# Live collaboration

Recto Studio supports direct, two-editor sessions in the native desktop app.
Use the same build on both computers. Recto requires `RECTO-LIVE-3` and refuses `RECTO-LIVE-2` and unknown banners. No account or cloud service is required.

## Start a session

1. Save the publication and open **Collaborate** in the toolbar.
2. Enter your computer's private IPv4 address and a port, for example `192.168.1.20:45782`. For two instances on one computer, use `127.0.0.1:45782`.
3. Confirm that you trust the network and editor, then choose **Host publication**. Recto generates a fresh 32-byte invitation key for this session.
4. While waiting, choose **Copy invitation key**. Send the address and 64 hexadecimal characters to one editor through a separate, private, authenticated channel. Clear clipboard history and avoid synced clipboards. Anyone with the key can join while the invitation is open.
5. The guest saves any open document, opens **Collaborate**, enters the host address and key, confirms trust and chooses **Join**. Keep Recto open to receive changes. Save your own copy when needed and choose **Disconnect** to stop sharing.

Keep the port off the public internet. Use a trusted LAN. The address policy still accepts only loopback and the RFC1918 private IPv4 ranges `10.0.0.0/8`, `172.16.0.0/12` and `192.168.0.0/16`. The entire Tailscale/CGNAT range (`100.64.0.0/10`) stays rejected pending separate review.

## What's synchronized

The initial publication and subsequent committed edits are exchanged as Yrs
CRDT updates. Independent frame properties and manuscript text changes can
merge independently. The editor validates incoming
publications and reconstructs threaded text before showing it. Local pan,
zoom, and selection are not shared. A guest receives an independent, unsaved
copy of the publication.

## Recover after a disconnect

1. Check the status bar and collaboration panel. Edits and the save location stay in the editor. Save a copy on each machine. A local save does not confirm peer delivery.
2. Compare the copies. Rejoining from the same open shared document requires a saved local copy with matching shared content. If they differ, reconcile changes manually, choose which copy to host and join from a blank publication on the other machine. Closing or replacing the document clears this in-memory guard.
3. Host again for a new invitation and reconnect manually. Hosting waits up to two minutes for a peer. Joining makes one connection attempt with a five-second timeout. Use a private IPv4 or loopback address and a nonzero port.

The first host snapshot uses sequence zero. Updates in each direction start at one. A replay or gap ends the connection before decoding that frame. The UI checks the document, canvas and metadata revisions and publication order. An edit during join cancels adoption. During an established session a stale preview must be recomputed against local edits.

## Encrypted transport and limits

Recto uses the pure-Rust resolver in [snow 0.10.3](https://docs.rs/snow/0.10.3/snow/) and [Noise NNpsk0](https://noiseprotocol.org/noise.html#pre-shared-symmetric-keys). The suite is `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s`. The public version banner is also the handshake prologue. The guest sends `join/<version>` and the host replies with `host/<version>` inside the authenticated handshake. The package version must match exactly, including any prerelease suffix. This check does not compare executable hashes. The host validates the first message before sending its Noise reply. Handshake reads have a five-second timeout and writes have a fifteen-second timeout. The key itself never travels over this connection. Recto keeps the invitation out of project files and logs.

Encrypted records protect the publication and committed edits against eavesdropping and undetected changes by LAN intermediaries without the key. Each direction has its own counter. Each record has a two-byte big-endian length and at most 65,535 bytes of ciphertext, including the 16-byte tag. The first encrypted chunk includes the update sequence and total size. Authentication, framing or ordering failures end the session before the affected update reaches the document decoder. There is no plaintext fallback.

The shared key grants access without identifying individuals. It cannot protect against a malicious invited editor, compromised device, leaked clipboard, traffic analysis or denial of service. Addresses, version banner, record sizes and timing remain visible. A failed join can consume the invitation. Host again to create a new one. Recto clears the invitation field but does not explicitly `zeroize` key material in memory. Offline CRDT snapshots remain unencrypted. Keep them private.

## Current limits

- Each session connects two editors directly.
- Updates are applied at edit-commit boundaries. Active local drags and text
  editing defer incoming changes. Live cursors and per-keystroke presence are
  not implemented.
- Complex simultaneous formatting, structural edits and references still need
  coordinated review. Receiving remote changes resets local undo history so an
  undo cannot silently roll back another editor's edits.
- No automatic reconnection or offline reconciliation. Save your work before
  starting a new session. Individual wire updates are limited to 128 MiB.

Loopback tests cover encrypted snapshots and bidirectional multi-record updates, wrong keys, altered records, downgrade attempts, disconnects, divergent and matching copies, metadata edits during join and out-of-order updates. Framing tests cover truncation, size limits and counter exhaustion. Cross-machine firewall settings still depend on the local network.
