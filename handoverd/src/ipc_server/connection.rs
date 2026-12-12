use super::*;

pub(crate) async fn remove_stale_socket(path: &Path) -> Result<(), ServerError> {
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_socket() {
        return Err(ServerError::UnsafeSocketPath(path.to_owned()));
    }
    if UnixStream::connect(path).await.is_ok() {
        return Err(ServerError::AlreadyRunning(path.to_owned()));
    }
    tokio::fs::remove_file(path).await?;
    Ok(())
}

pub(crate) async fn handle_client(
    stream: UnixStream,
    state: Arc<RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    messaging: Option<MessagingHub>,
) -> Result<(), IpcError> {
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut subscription: Option<broadcast::Receiver<StateEvent>> = None;
    let mut flags = SubscriptionFlags::default();

    loop {
        let request = if let Some(receiver) = subscription.as_mut() {
            // A read can consume a partial frame before awaiting more bytes.
            // Keep that future alive across outbound events instead of dropping
            // its accumulated prefix whenever another select branch wins.
            let request = read_json_line::<_, Request>(&mut reader);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    result = &mut request => break result,
                    event = receiver.recv() => {
                        match event {
                            Ok(event) if matches!(event, StateEvent::PagesChanged | StateEvent::ShareReceived(_) | StateEvent::ShareProgress(_) | StateEvent::ShareResult(_) | StateEvent::FileDownload(_)) && !flags.shares => {}
                            Ok(event) if matches!(event, StateEvent::AudioStream(_) | StateEvent::AudioControlsUpdated(_)) && !flags.audio => {}
                            Ok(event) if matches!(event, StateEvent::DeviceVolume(_) | StateEvent::DeviceVolumeResult(_) | StateEvent::CallAudioControls(_)) && !flags.phone_audio => {}
                            Ok(event) if matches!(event, StateEvent::Media(_)) && !flags.media => {}
                            Ok(event) if matches!(event, StateEvent::Messaging(_)) && !flags.messages => {}
                            Ok(event) => write_json_line(&mut writer, &message_from_event(event)).await?,
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                debug!(skipped, "IPC client lagged; sending current snapshot");
                                // Subscribe at the current tail before taking state. Retained
                                // events precede the replacement snapshot and must not replay
                                // older values over it. Events arriving during the snapshot
                                // remain queued on the new receiver.
                                *receiver = receiver.resubscribe();
                                write_json_line(
                                    &mut writer,
                                    &ServerMessage::new(snapshot_payload(
                                        &state,
                                        flags.media,
                                        flags.messages,
                                    )),
                                )
                                .await?;
                                if flags.audio {
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::AudioStreams {
                                        streams: native_backend().map_or_else(Vec::new, |native| native.audio_streams()),
                                    })).await?;
                                    if let Some(snapshot) = native_backend().and_then(|native| native.cached_audio_controls()) {
                                        write_json_line(&mut writer, &ServerMessage::new(ServerPayload::AudioControlsUpdated { snapshot })).await?;
                                    }
                                }
                                if flags.phone_audio {
                                    let (states, controls) = {
                                        let store = state.read().unwrap_or_else(std::sync::PoisonError::into_inner);
                                        (store.volumes.values().cloned().collect(), store.call_audio_controls.clone().unwrap_or_default())
                                    };
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::DeviceVolumes { states })).await?;
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::CallAudioControls { controls })).await?;
                                }
                                if flags.messages {
                                    let operations = state.read().unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .messaging().snapshot_outgoing();
                                    if !operations.is_empty() {
                                        write_json_line(
                                            &mut writer,
                                            &ServerMessage::new(ServerPayload::OutgoingOperations {
                                                operations,
                                                done: true,
                                            }),
                                        )
                                        .await?;
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        }
                    }
                }
            }
        } else {
            let Some(request) =
                read_pre_subscription_request(&mut reader, PRE_SUBSCRIPTION_TIMEOUT).await
            else {
                return Ok(());
            };
            request
        };
        if !handle_request_result(
            request,
            &mut writer,
            &state,
            &events,
            &messaging,
            &mut subscription,
            &mut flags,
        )
        .await?
        {
            return Ok(());
        }
    }
}

pub(crate) async fn read_pre_subscription_request<R>(
    reader: &mut R,
    wait: Duration,
) -> Option<Result<Option<Request>, IpcError>>
where
    R: AsyncBufRead + Unpin,
{
    timeout(wait, read_json_line::<_, Request>(reader))
        .await
        .ok()
}

pub(crate) enum WaylandClipboard {
    Text {
        text: String,
        html: Option<String>,
        uri: Option<String>,
    },
    File {
        path: PathBuf,
        mime: String,
    },
}

pub(crate) async fn read_wayland_clipboard() -> Result<WaylandClipboard, ()> {
    let offered = crate::clipboard::offered_types().await.ok_or(())?;
    let selected = offered
        .iter()
        .find(|mime| mime.as_str() == "image/png")
        .or_else(|| offered.iter().find(|mime| mime.starts_with("image/")));
    if let Some(mime) = selected {
        let extension = mime
            .strip_prefix("image/")
            .unwrap_or("bin")
            .replace('/', "_");
        // Clipboard temps live in the runtime directory (0700), not the
        // world-writable temp dir: another local user must not be able
        // to swap the file between capture and streaming.
        let directory = runtime_directory().map_err(|_| ())?;
        let path = directory.join(format!(
            "handover-clipboard-{}-{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| ())?
                .as_nanos(),
            extension
        ));
        let mime_owned = mime.to_owned();
        let bytes = tokio::task::spawn_blocking(move || {
            let mut command = std::process::Command::new("wl-paste");
            command.args(["--no-newline", "--type", &mime_owned]);
            let output =
                crate::local_cmd::output_bounded(&mut command, 10 * 1024 * 1024).map_err(|_| ())?;
            if !output.status.success() || output.stdout.len() > 10 * 1024 * 1024 {
                return Err(());
            }
            Ok(output.stdout)
        })
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
        tokio::fs::write(&path, bytes).await.map_err(|_| ())?;
        // Restrict the temp before the backend streams it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .await
                .is_err()
            {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(());
            }
        }
        return Ok(WaylandClipboard::File {
            path,
            mime: mime.to_owned(),
        });
    }
    let html = if let Some(mime) = crate::clipboard::text_type(&offered, "text/html") {
        crate::clipboard::read_text_mime(mime).await
    } else {
        None
    };
    let uri = if let Some(mime) = crate::clipboard::text_type(&offered, "text/uri-list") {
        Some(crate::clipboard::read_text_mime(mime).await.ok_or(())?)
    } else {
        None
    };
    if let Some(path) = crate::clipboard::file_uri(uri.as_deref().unwrap_or_default())? {
        let staged =
            tokio::task::spawn_blocking(move || -> Result<Option<(PathBuf, String)>, ()> {
                use std::io::Read;
                use std::os::unix::fs::OpenOptionsExt;
                const MAX_CLIPBOARD_FILE: u64 = 10 * 1024 * 1024;
                let metadata = fs::metadata(&path).map_err(|_| ())?;
                if !metadata.is_file() || metadata.len() > MAX_CLIPBOARD_FILE {
                    return Ok(None);
                }
                let name = path.file_name().and_then(|name| name.to_str()).ok_or(())?;
                let extension = Path::new(name)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("octet-stream");
                let mime = match extension.to_ascii_lowercase().as_str() {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "gif" => "image/gif",
                    "webp" => "image/webp",
                    "pdf" => "application/pdf",
                    _ => "application/octet-stream",
                };
                let copy = runtime_directory().map_err(|_| ())?.join(format!(
                    "handover-clipboard-{}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_err(|_| ())?
                        .as_nanos(),
                    name
                ));
                // Private runtime temp, created exclusively as 0600:
                // clipboard-selected files must never pass through
                // the shared temp directory.
                let result = (|| -> Result<(), ()> {
                    let mut staged = std::fs::OpenOptions::new();
                    staged.write(true).create_new(true).mode(0o600);
                    let mut staged = staged.open(&copy).map_err(|_| ())?;
                    let source = std::fs::File::open(&path).map_err(|_| ())?;
                    let copied =
                        std::io::copy(&mut source.take(MAX_CLIPBOARD_FILE + 1), &mut staged)
                            .map_err(|_| ())?;
                    if copied > MAX_CLIPBOARD_FILE {
                        return Err(());
                    }
                    Ok(())
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&copy);
                    return Err(());
                }
                Ok(Some((copy, mime.to_owned())))
            })
            .await
            .map_err(|_| ())??;
        let (path, mime) = staged.ok_or(())?;
        return Ok(WaylandClipboard::File { path, mime });
    }
    let uri = uri.as_deref().and_then(crate::clipboard::web_uri);
    let plain_mime = crate::clipboard::text_type(&offered, "text/plain");
    let text = if let Some(mime) = plain_mime {
        crate::clipboard::read_text_mime(mime).await.ok_or(())?
    } else if let Some(html) = &html {
        strip_html_text(html)
    } else if let Some(uri) = &uri {
        uri.clone()
    } else {
        return Err(());
    };
    // Preserve a usable plain representation when the combined clip cannot fit.
    let html = html.filter(|h| text.len() + h.len() <= 48 * 1024);
    let uri =
        uri.filter(|u| text.len() + html.as_ref().map_or(0, String::len) + u.len() <= 48 * 1024);
    Ok(WaylandClipboard::Text { text, html, uri })
}

pub(crate) fn strip_html_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for character in html.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(character),
            _ => {}
        }
    }
    text
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a private Wayland compositor and wl-clipboard"]
async fn private_wayland_clipboard_round_trip() {
    assert_eq!(
        std::env::var("WAYLAND_DISPLAY").as_deref(),
        Ok("handover-clipboard-test")
    );
    let check_gtk = |image: Option<&Path>| {
        if std::env::var_os("HANDOVER_TEST_GTK_PASTE").is_some() {
            let mut reader = std::process::Command::new("python3");
            reader
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../scripts/gtk_clipboard_reader.py"
                ))
                .args(image);
            assert!(reader.status().unwrap().success());
        }
    };
    let clip = handover_core::ClipboardText {
        device_id: DeviceId::new("phone"),
        text: "Example ✓".into(),
        html: Some("<b>Example ✓</b>".into()),
        uri: Some("https://example.org/page#section".into()),
    };
    crate::clipboard::apply(&clip);
    check_gtk(None);
    let WaylandClipboard::Text { text, html, uri } = read_wayland_clipboard().await.unwrap() else {
        panic!("expected rich text")
    };
    assert_eq!(text, clip.text);
    assert_eq!(html, clip.html);
    assert_eq!(uri, clip.uri);

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(runtime_directory().unwrap()).unwrap();
    let image = dir.path().join("clip.png");
    let bytes = include_bytes!("../../../handover-control/tests/fixtures/images/sample.png");
    fs::write(&image, bytes).unwrap();
    crate::clipboard::apply_file(image.to_str().unwrap(), "image/png");
    check_gtk(Some(&image));
    let WaylandClipboard::File { path, mime } = read_wayland_clipboard().await.unwrap() else {
        panic!("expected PNG")
    };
    assert_eq!(mime, "image/png");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(path).unwrap();

    let url = Url::from_file_path(&image).unwrap();
    let list = dir.path().join("selection");
    fs::write(&list, format!("{url}\r\n{url}\r\n")).unwrap();
    crate::clipboard::apply_file(list.to_str().unwrap(), "text/uri-list");
    assert!(read_wayland_clipboard().await.is_err());
    fs::write(&list, format!("# one file\r\n{url}\r\n")).unwrap();
    crate::clipboard::apply_file(list.to_str().unwrap(), "text/uri-list");
    let WaylandClipboard::File { path, mime } = read_wayland_clipboard().await.unwrap() else {
        panic!("expected one copied file")
    };
    assert_eq!(mime, "image/png");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(path).unwrap();
}
