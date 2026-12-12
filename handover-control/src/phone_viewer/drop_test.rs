use super::*;
use handover_core::*;
use handover_ipc::{
    Method, Request, ServerMessage, ServerPayload, read_json_line, write_json_line,
};
use std::time::{Duration, Instant};
use tokio::{
    io::BufReader,
    net::{UnixListener, UnixStream},
};

async fn request(socket: &mut BufReader<UnixStream>) -> Method {
    read_json_line::<_, Request>(socket)
        .await
        .unwrap()
        .unwrap()
        .method
}

async fn reply(socket: &mut BufReader<UnixStream>, payload: ServerPayload) {
    write_json_line(socket.get_mut(), &ServerMessage::new(payload))
        .await
        .unwrap();
}

async fn receiver(listener: &UnixListener, uri: String, reject: bool) {
    let mut events = BufReader::new(listener.accept().await.unwrap().0);
    assert!(matches!(
        request(&mut events).await,
        Method::Subscribe { shares: true, .. }
    ));
    reply(
        &mut events,
        ServerPayload::Subscribed {
            devices: vec![],
            notifications: vec![],
            media_sessions: vec![],
            calls: vec![],
            messaging_accounts: vec![],
            conversations: vec![],
            typing_states: vec![],
            read_states: vec![],
        },
    )
    .await;
    let mut commands = BufReader::new(listener.accept().await.unwrap().0);
    assert!(matches!(
        request(&mut commands).await,
        Method::RemoteDesktopSessions
    ));
    let phone = DeviceId::new("fixture-phone");
    reply(
        &mut commands,
        ServerPayload::RemoteDesktopSessions {
            sessions: vec![RemoteDesktopSession {
                session_id: "active".into(),
                device_id: phone.clone(),
                target: RemoteDesktopTarget::Phone,
                mode: RemoteDesktopMode::Desktop,
                phase: RemoteDesktopPhase::Connected,
                input_allowed: false,
                screen_allowed: true,
                preview_enabled: true,
                failure: None,
            }],
        },
    )
    .await;
    assert!(matches!(request(&mut commands).await,
            Method::ShareViewerFile { device_id, session_id, file_url }
            if device_id == phone && session_id == "active" && file_url == uri));
    if reject {
        write_json_line(
            commands.get_mut(),
            &ServerMessage::protocol_error(
                handover_ipc::ErrorCode::InvalidResource,
                "session ended",
            ),
        )
        .await
        .unwrap();
        return;
    }
    reply(
        &mut commands,
        ServerPayload::ShareAccepted {
            device_id: phone.clone(),
            transfer_id: Some("fixture".into()),
        },
    )
    .await;
    for (device_id, id, status) in [
        (DeviceId::new("another"), "fixture", ShareStatus::Failed),
        (phone.clone(), "other", ShareStatus::Failed),
        (phone, "fixture", ShareStatus::Completed),
    ] {
        reply(
            &mut events,
            ServerPayload::ShareResult {
                result: ShareResult {
                    device_id,
                    transfer_id: id.into(),
                    status,
                    reason: None,
                },
            },
        )
        .await;
    }
}

fn pump_until(mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < end, "GTK drop timed out");
        gtk::glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
#[ignore = "requires scripts/test-handover-control.py --viewer-drop with private Xvfb"]
fn drag_file_to_phone() {
    let root = std::path::PathBuf::from(std::env::var_os("HANDOVER_CONTROL_TEST_ROOT").unwrap());
    let socket = handover_ipc::socket_path().unwrap();
    assert!(socket.starts_with(root.join("runtime")));
    gtk::init().unwrap();
    let path = root.join("fixture ✓.txt");
    std::fs::write(&path, b"fixture").unwrap();
    let file = gtk::gio::File::for_path(path);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime.block_on(async { UnixListener::bind(socket).unwrap() });
    let listener = std::sync::Arc::new(listener);

    let window = gtk::Window::builder()
        .title("DropFixture")
        .decorated(false)
        .default_width(500)
        .default_height(400)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let source = gtk::Label::new(Some("Drag this file"));
    source.set_height_request(80);
    let drag = gtk::DragSource::new();
    drag.set_actions(gtk::gdk::DragAction::COPY);
    drag.set_content(Some(&gtk::gdk::ContentProvider::for_bytes(
        "text/uri-list",
        &gtk::glib::Bytes::from_owned(format!("{}\r\n", file.uri()).into_bytes()),
    )));
    source.add_controller(drag);
    let origin = gtk::Window::builder()
        .title("FileSource")
        .decorated(false)
        .default_width(500)
        .child(&source)
        .build();
    origin.present();
    let picture = gtk::Picture::new();
    picture.set_vexpand(true);
    content.append(&picture);
    let status = install_drop(&picture, "active".into());
    content.append(&status);
    window.set_child(Some(&content));
    window.present();
    pump_until(|| picture.height() > 100);
    for (reject, expected) in [(true, "File declined."), (false, "Saved on phone.")] {
        let listener = listener.clone();
        let uri = file.uri().to_string();
        let daemon = runtime.spawn(async move { receiver(&listener, uri, reject).await });
        // Move between two top-level windows so X11 negotiates the URI list.
        let mut pointer = std::process::Command::new("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "FileSource",
                "windowmove",
                "0",
                "0",
            ])
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "DropFixture",
                "windowmove",
                "0",
                "100",
            ])
            .args(["sleep", "0.3", "mousemove", "150", "40", "mousedown", "1"])
            .args(["sleep", "0.1", "mousemove", "150", "65"])
            .args(["sleep", "0.2", "mousemove", "150", "140"])
            .args(["sleep", "0.2", "mousemove", "160", "190"])
            .args(["sleep", "0.2", "mousemove", "170", "220"])
            .args(["sleep", "0.2", "mouseup", "1"])
            .spawn()
            .unwrap();
        pump_until(|| daemon.is_finished());
        assert!(pointer.wait().unwrap().success());
        runtime.block_on(daemon).unwrap();
        pump_until(|| status.text().starts_with(expected));
    }
    origin.close();
    window.close();
}
