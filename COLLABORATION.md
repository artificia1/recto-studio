# Live collaboration

Recto Studio supports direct, two-editor sessions in the native desktop app.
Both editors must use the same release. No account or cloud service is required.

## Start a session

1. Save your publication and open **Share** in the toolbar.
2. Enter your computer's private IPv4 address and a port, for example `192.168.1.20:45782`. For two instances on one computer, use `127.0.0.1:45782`.
3. Generate an invitation code, confirm that you trust the network and editor,
   and choose **Host publication**.
4. Give your collaborator the address and invitation code privately. They open
   **Share**, enter both values, confirm trust, and choose **Join**. Save any
   unrelated open document before joining.
5. When connected, you can close the panel and continue editing. Save your own
   copy when needed. Choose **Disconnect** to stop sharing.

The session uses a direct private-network TCP connection with a random
invitation code. It is **not encrypted**; do not expose the port to the public
internet. Use only a trusted private LAN or an encrypted private VPN.

## What's synchronized

The initial publication and subsequent committed edits are exchanged as Yrs
CRDT updates. Independent frame properties and manuscript text changes can
merge rather than replacing the whole document. The editor validates incoming
publications and reconstructs threaded text before showing it. Local pan,
zoom, and selection are not shared. A guest receives an independent, unsaved
copy of the publication.

## Current limits

- Two editors per session, not a hosted room or a multi-peer relay.
- Updates are applied at edit-commit boundaries; active local drags and text
  editing defer incoming changes. Live cursors and per-keystroke presence are
  not implemented.
- Complex simultaneous formatting, structural edits and references still need
  coordinated review. Receiving remote changes resets local undo history so an
  undo cannot silently roll back another editor's edits.
- No automatic reconnection or offline reconciliation. Save your work before
  starting a new session. Individual wire updates are limited to 128 MiB.

Loopback integration tests exercise real network connections and bidirectional
updates between two independent editor sessions. CRDT tests cover Unicode text,
collection ordering and independent concurrent changes. Cross-machine firewall
and VPN configuration still depends on the user's network.
