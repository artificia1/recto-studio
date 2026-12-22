use super::StudioApp;
use crate::collaboration::{invitation, test_host::Host};
use recto_core::model::types::ProjectState;
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn join(app: &mut StudioApp, ctx: &egui::Context, state: &ProjectState) -> Host {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    app.collaboration_trusted = true;
    app.collaboration_address = listener.local_addr().unwrap().to_string();
    let key = invitation().unwrap();
    app.collaboration_code = key.clone();
    app.start_collaboration(ctx, true);
    assert!(app.collaboration.is_some(), "{}", app.collaboration_status);
    Host::accept(listener, &key, state)
}

fn wait(app: &mut StudioApp, ctx: &egui::Context, done: impl Fn(&StudioApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.update_collaboration(ctx);
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "{}", app.collaboration_status);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn failed_host_start_clears_invitation_without_disclosing_it() {
    let ctx = egui::Context::default();
    let mut app = StudioApp::new_headless();
    app.collaboration_trusted = true;

    // A synchronous startup error must leave the Join field empty.
    let previous = invitation().unwrap();
    app.collaboration_code = previous.clone();
    app.collaboration_address = "invalid".into();
    app.start_collaboration(&ctx, false);
    assert!(app.collaboration.is_none());
    assert!(app.collaboration_code.is_empty());
    assert!(!app.collaboration_status.contains(&previous));
    assert!(!app.session.status_message.contains(&previous));

    // Binding fails in the worker after the host has generated its real key.
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    app.collaboration_address = occupied.local_addr().unwrap().to_string();
    app.start_collaboration(&ctx, false);
    let generated = app.collaboration_code.clone();
    assert!(generated.len() == 64 && generated != previous);
    wait(&mut app, &ctx, |app| app.collaboration.is_none());
    assert!(app.collaboration_code.is_empty());
    assert!(app.collaboration_status.contains("Disconnected"));
    assert!(!app.collaboration_status.contains(&generated));
    assert!(!app.session.status_message.contains(&generated));
}

#[test]
fn lost_connection_and_stale_reconnect_preserve_the_local_copy() {
    let ctx = egui::Context::default();
    let mut app = StudioApp::new_headless();
    let mut state = app.session.state.clone();
    state.settings.title = "Host version".into();
    let host = join(&mut app, &ctx, &state);
    wait(&mut app, &ctx, |app| !app.collaboration_joining);
    assert_eq!(app.session.state.settings.title, "Host version");
    app.session.state.settings.title = "Offline café".into();
    app.session.commit_title_edit();
    drop(host);
    wait(&mut app, &ctx, |app| app.collaboration.is_none());
    assert!(app.session.dirty && app.session.status_message.contains("Local edits kept"));
    app.start_collaboration(&ctx, true);
    assert!(app.collaboration.is_none() && app.collaboration_status.contains("Save the current"));
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("saved.recto");
    app.session.save_project_path(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let _stale = join(&mut app, &ctx, &state);
    wait(&mut app, &ctx, |app| app.collaboration.is_none());
    assert!(
        app.session.status_message.contains("host copy differs"),
        "{}",
        app.session.status_message
    );
    assert_eq!(app.session.state.settings.title, "Offline café");
    assert_eq!(app.session.current_file.as_deref(), Some(path.as_path()));
    assert_eq!(std::fs::read(path).unwrap(), original);
    let same = app.session.state.clone();
    let _current = join(&mut app, &ctx, &same);
    wait(&mut app, &ctx, |app| !app.collaboration_joining);
    assert!(
        app.collaboration.is_some(),
        "{}",
        app.session.status_message
    );
    assert_eq!(app.session.state.settings.title, "Offline café");
}

#[test]
fn replay_and_sequence_gap_do_not_replace_unsaved_edits() {
    enum Fault {
        Sequence(u64),
        Replay,
        Tamper,
    }
    for fault in [
        Fault::Sequence(0),
        Fault::Sequence(2),
        Fault::Replay,
        Fault::Tamper,
    ] {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let state = app.session.state.clone();
        let mut host = join(&mut app, &ctx, &state);
        wait(&mut app, &ctx, |app| !app.collaboration_joining);
        app.session.state.settings.title = "Newer manuscript".into();
        app.session.commit_title_edit();
        let revision = app.session.document_revision();
        let expected = match fault {
            Fault::Sequence(sequence) => {
                host.send_snapshot(sequence);
                "out-of-order"
            }
            Fault::Replay => {
                host.replay_record();
                "authentication failed"
            }
            Fault::Tamper => {
                host.tamper_record();
                "authentication failed"
            }
        };
        wait(&mut app, &ctx, |app| app.collaboration.is_none());
        assert!(
            app.collaboration_status.contains(expected),
            "{}",
            app.collaboration_status
        );
        assert_eq!(app.session.state.settings.title, "Newer manuscript");
        assert_eq!(app.session.document_revision(), revision);
        assert!(app.session.dirty);
    }
}

#[test]
fn pending_join_cannot_replace_a_metadata_only_edit_even_after_save() {
    let ctx = egui::Context::default();
    let mut app = StudioApp::new_headless();
    let mut state = app.session.state.clone();
    state.settings.title = "Delayed snapshot".into();
    let canvas = app.session.canvas_revision;
    let _host = join(&mut app, &ctx, &state);
    app.session.commit_frame_metadata("Changed reading order");
    assert_eq!(app.session.canvas_revision, canvas);
    let folder = tempfile::tempdir().unwrap();
    app.session
        .save_project_path(&folder.path().join("new.recto"))
        .unwrap();
    wait(&mut app, &ctx, |app| app.collaboration.is_none());
    assert!(app.session.status_message.contains("Join canceled"));
    assert_ne!(app.session.state.settings.title, "Delayed snapshot");
}

#[test]
fn rejected_handshakes_send_no_snapshot_and_preserve_host_edits() {
    use crate::collaboration::test_host::Fault;
    let ctx = egui::Context::default();
    let mut app = StudioApp::new_headless();
    app.collaboration_trusted = true;
    app.session.state.settings.title = "Private draft".into();
    app.session.commit_title_edit();
    let revision = app.session.document_revision();
    let mut previous = String::new();
    for fault in [
        Fault::WrongKey,
        Fault::Tamper,
        Fault::Truncate,
        Fault::OldBanner,
        Fault::UnknownBanner,
        Fault::WrongRole,
        Fault::WrongPrologue,
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        app.collaboration_address = listener.local_addr().unwrap().to_string();
        drop(listener);
        app.start_collaboration(&ctx, false);
        wait(&mut app, &ctx, |app| {
            app.collaboration_status.starts_with("Waiting")
        });
        let key = app.collaboration_code.clone();
        assert!(key.len() == 64 && key != previous);
        fault.try_join(&app.collaboration_address, &key);
        wait(&mut app, &ctx, |app| app.collaboration.is_none());
        assert!(app.collaboration_status.contains(fault.expected()));
        assert!(!app.collaboration_status.contains(&key));
        assert!(!app.session.status_message.contains(&key));
        assert!(app.collaboration_code.is_empty());
        assert_eq!(app.session.state.settings.title, "Private draft");
        assert_eq!(app.session.document_revision(), revision);
        assert!(app.session.dirty);
        previous = key;
    }
}
