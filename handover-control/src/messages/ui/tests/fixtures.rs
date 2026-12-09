use super::*;

pub(super) const ACCOUNT: &str = "gmessages:gui-test";
pub(super) const THREAD: &str = "thread-1";

pub(super) fn id() -> ConversationId {
    ConversationId::new(MessagingAccountId::new(ACCOUNT), THREAD)
}

pub(super) fn fixture() -> (MessagingAccount, Conversation) {
    let account = MessagingAccount {
        id: MessagingAccountId::new(ACCOUNT),
        label: "Test account".into(),
        connected: true,
        authenticated: true,
    };
    let conversation = Conversation {
        id: id(),
        kind: ConversationKind::Direct,
        transport: TransportKind::Rcs,
        title: Some("Alex Example".into()),
        participants: vec![Participant {
            local_id: "alex".into(),
            display_name: Some("Alex Example".into()),
            address: Some("+1 (312) 555-0100".into()),
            is_self: false,
        }],
        latest_message_id: None,
        last_activity_at: Some(1794407100000000),
        unread_count: Some(0),
        cursor: None,
        capabilities: [
            MessagingCapability::Text,
            MessagingCapability::Replies,
            MessagingCapability::Reactions,
            MessagingCapability::Media,
        ]
        .into_iter()
        .collect(),
    };
    (account, conversation)
}

pub(super) fn make_media_fixtures(root: &std::path::Path) -> (PathBuf, String) {
    let directory = root.join("fixtures");
    std::fs::create_dir_all(&directory).expect("create private fixture directory");
    let image = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 24, 24)
        .expect("allocate fixture image");
    for y in 0..24 {
        for x in 0..24 {
            let (r, g, b) = if (x / 6 + y / 6) % 2 == 0 {
                (59, 130, 244)
            } else {
                (245, 158, 11)
            };
            image.put_pixel(x, y, r, g, b, 255);
        }
    }
    let photo = image
        .save_to_bufferv("png", &[])
        .expect("encode fixture contact PNG");
    let staged_path = directory.join("inline-map.heic");
    std::fs::write(
        &staged_path,
        include_bytes!("../../../../tests/fixtures/images/sample.heic"),
    )
    .expect("write fixture attachment HEIC");
    (staged_path, glib::base64_encode(&photo).to_string())
}

pub(super) fn make_av_fixtures(root: &std::path::Path) -> (PathBuf, PathBuf) {
    let directory = root.join("fixtures");
    std::fs::create_dir_all(&directory).expect("create private media fixture directory");

    let audio_path = directory.join("sample.wav");
    let sample_rate = 8_000u32;
    let samples = sample_rate * 3;
    let data_len = samples * 2;
    let mut wav = Vec::with_capacity((44 + data_len) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..samples {
        let sample = ((index as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32).sin()
            * 400.0) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(&audio_path, wav).expect("write short WAV fixture");

    let video_path = directory.join("sample.webm");
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=160x120:d=3",
            "-an",
            "-c:v",
            "libvpx",
            "-y",
        ])
        .arg(&video_path)
        .status()
        .expect("ffmpeg is required to create the tiny video fixture");
    assert!(
        status.success(),
        "ffmpeg failed to create the video fixture"
    );
    (audio_path, video_path)
}

pub(super) fn assert_media_fd_stream_opens(path: &std::path::Path) {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let source = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .expect("open local media fixture without following symlinks");
    let fd_path = format!("/proc/self/fd/{}", source.as_raw_fd());
    assert!(
        gtk::gio::File::for_path(fd_path)
            .read(None::<&gtk::gio::Cancellable>)
            .is_ok(),
        "GTK GIO can read the pinned local media descriptor"
    );
}

pub(super) fn conversations() -> Vec<Conversation> {
    let first = fixture().1;
    let mut items = vec![first];
    for (local_id, title, kind, transport, address, unread, activity) in [
        (
            "scroll-history",
            Some("Scroll history"),
            ConversationKind::Direct,
            TransportKind::Rcs,
            None,
            0,
            1794407200000000i64,
        ),
        (
            "maya-chen",
            Some("Maya Chen"),
            ConversationKind::Direct,
            TransportKind::Rcs,
            None,
            1,
            1794407000000000i64,
        ),
        (
            "phone-415",
            None,
            ConversationKind::Direct,
            TransportKind::Sms,
            Some("+1 (415) 555-0124"),
            0,
            1794406800000000i64,
        ),
        (
            "weekend-crew",
            Some("Weekend Crew"),
            ConversationKind::Group,
            TransportKind::Rcs,
            None,
            2,
            1794406600000000i64,
        ),
        (
            "priya-nair",
            Some("Priya Nair"),
            ConversationKind::Direct,
            TransportKind::Rcs,
            None,
            0,
            1794406400000000i64,
        ),
        (
            "phone-310",
            None,
            ConversationKind::Direct,
            TransportKind::Sms,
            Some("+1 (310) 555-0186"),
            0,
            1794406200000000i64,
        ),
        (
            "hiking-group",
            Some("Saturday hikers"),
            ConversationKind::Group,
            TransportKind::Mms,
            None,
            0,
            1794406000000000i64,
        ),
        (
            "jordan-lee",
            Some("Jordan Lee"),
            ConversationKind::Direct,
            TransportKind::Rcs,
            None,
            0,
            1794405800000000i64,
        ),
        (
            "family-chat",
            Some("Family"),
            ConversationKind::Group,
            TransportKind::Rcs,
            None,
            3,
            1794405600000000i64,
        ),
        (
            "mom-phone",
            Some("Mom"),
            ConversationKind::Direct,
            TransportKind::Sms,
            Some("+1 (206) 555-0142"),
            0,
            1794405400000000i64,
        ),
    ] {
        let person_name = title.map(str::to_owned);
        let address = address.map(str::to_owned);
        let participant_name = person_name.clone().or_else(|| address.clone());
        let participants = if kind == ConversationKind::Group {
            vec![
                Participant {
                    local_id: "contact-1".into(),
                    display_name: Some("Maya Chen".into()),
                    address: Some("3125550100".into()),
                    is_self: false,
                },
                Participant {
                    local_id: "contact-2".into(),
                    display_name: Some("Jordan Lee".into()),
                    address: Some("Jordan@Example.test".into()),
                    is_self: false,
                },
            ]
        } else {
            vec![Participant {
                local_id: local_id.into(),
                display_name: participant_name,
                address,
                is_self: false,
            }]
        };
        items.push(Conversation {
            id: ConversationId::new(MessagingAccountId::new(ACCOUNT), local_id),
            kind,
            transport,
            title: person_name,
            participants,
            latest_message_id: None,
            last_activity_at: Some(activity),
            unread_count: Some(unread),
            cursor: None,
            capabilities: [MessagingCapability::Text, MessagingCapability::Replies]
                .into_iter()
                .collect(),
        });
    }
    items
}

pub(super) fn preview_message(conversation: &Conversation) -> Value {
    let participant = conversation.participants.first();
    let sender = Participant {
        local_id: participant
            .map_or("contact", |value| value.local_id.as_str())
            .into(),
        display_name: participant.and_then(|value| value.display_name.clone()),
        address: participant.and_then(|value| value.address.clone()),
        is_self: false,
    };
    let text = match conversation.id.local_id.as_str() {
        "thread-1" => {
            "Will do. Riverside Market looks lovely — here’s the address: https://example.test/riverside"
        }
        "maya-chen" => "I can bring coffee for everyone ☕",
        "phone-415" => "Running about ten minutes late",
        "weekend-crew" => "Maya: The north trail is open again!",
        "priya-nair" => "That sounds perfect, thank you!",
        "phone-310" => "Can you call me when you arrive?",
        "hiking-group" => "Jordan: Meet by the trailhead at 9?",
        "jordan-lee" => "Sent you the photos from yesterday",
        "family-chat" => "Dinner is at 6:30 on Sunday",
        _ => "I’m on my way now",
    };
    json!({
        "id": {"conversation_id": conversation.id, "local_id": "preview-1"},
        "sender": sender,
        "transport": conversation.transport,
        "sent_at": conversation.last_activity_at,
        "text": text,
        "attachments": [], "reply_to": null, "reactions": [], "deleted": false
    })
}

pub(super) fn guard() -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("HANDOVER_MESSAGES_TEST_ROOT")
            .expect("run scripts/test-handover-messages.py"),
    );
    let runtime = root.join("runtime");
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        Some(runtime.clone())
    );
    runtime.join("handover/handoverd.sock")
}

pub(super) fn send_json(stream: &mut UnixStream, value: Value) {
    let _ = writeln!(stream, "{}", value);
    let _ = stream.flush();
}

pub(super) fn is_media_send(request: &serde_json::Value) -> bool {
    matches!(
        request["method"].as_str(),
        Some("messages.send_file" | "messages.send_files")
    )
}

pub(super) fn response(kind: &str, fields: Value) -> Value {
    let mut value = json!({"protocol": 1, "type": kind});
    if let (Some(dst), Some(src)) = (value.as_object_mut(), fields.as_object()) {
        dst.extend(src.clone());
    }
    value
}
