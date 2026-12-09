use super::*;

pub(super) struct FixtureState {
    pub(super) fail_send: Arc<AtomicBool>,
    pub(super) disconnect_subscription: Arc<AtomicBool>,
    pub(super) subscriptions: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) subscription_writer: Arc<Mutex<Option<UnixStream>>>,
    pub(super) requests: Arc<Mutex<Vec<Value>>>,
    pub(super) sent: Arc<Mutex<Vec<String>>>,
    pub(super) drafts: Arc<Mutex<std::collections::BTreeMap<String, Value>>>,
    pub(super) attachment_drafts: Arc<Mutex<std::collections::BTreeMap<String, Value>>>,
    pub(super) outgoing: Arc<Mutex<std::collections::BTreeMap<String, Value>>>,
}

pub(super) fn fake_server(
    path: PathBuf,
    state: FixtureState,
    staged_path: PathBuf,
    photo_base64: String,
    attachment_staging: PathBuf,
) -> thread::JoinHandle<()> {
    let FixtureState {
        fail_send,
        disconnect_subscription,
        subscriptions,
        subscription_writer,
        requests,
        sent,
        drafts,
        attachment_drafts,
        outgoing,
    } = state;
    let settings = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, Value>::new(),
    ));
    let staged_path = staged_path.to_string_lossy().into_owned();
    let listener = UnixListener::bind(path).unwrap();
    thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(stream) = connection else { break };
            let fail_send = fail_send.clone();
            let disconnect_subscription = disconnect_subscription.clone();
            let subscriptions = subscriptions.clone();
            let subscription_writer = subscription_writer.clone();
            let requests = requests.clone();
            let sent = sent.clone();
            let drafts = drafts.clone();
            let attachment_drafts = attachment_drafts.clone();
            let outgoing = outgoing.clone();
            let settings = settings.clone();
            let staged_path = staged_path.clone();
            let attachment_staging = attachment_staging.clone();
            let photo_base64 = photo_base64.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line.is_empty() {
                    return;
                }
                let request: Value = serde_json::from_str(&line).unwrap();
                requests.lock().unwrap().push(request.clone());
                let method = request["method"].as_str().unwrap_or("");
                let mut stream = stream;
                let (account, conversation) = fixture();
                let all_conversations = conversations();
                match method {
                    "subscribe" => {
                        subscriptions.fetch_add(1, Ordering::SeqCst);
                        disconnect_subscription.store(false, Ordering::SeqCst);
                        send_json(
                            &mut stream,
                            response(
                                "subscribed",
                                json!({"devices": [], "notifications": [], "media_sessions": [], "calls": [], "messaging_accounts": [account], "conversations": all_conversations, "typing_states": [], "read_states": [{"conversation_id":{"account_id":ACCOUNT,"local_id":"family-chat"},"last_read_message_id":null,"unread":false}]}),
                            ),
                        );
                        for operation in outgoing.lock().unwrap().values() {
                            send_json(
                                &mut stream,
                                response("outgoing_operation", json!({"operation":operation})),
                            );
                        }
                        *subscription_writer.lock().unwrap() = stream.try_clone().ok();
                        // Keep the subscription open until UI exits. The client uses it only for events.
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
                        while !disconnect_subscription.load(Ordering::SeqCst) {
                            let mut sink = String::new();
                            match reader.read_line(&mut sink) {
                                Ok(0) => break,
                                Ok(_) => {}
                                Err(error)
                                    if matches!(
                                        error.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) => {}
                                Err(_) => break,
                            }
                        }
                        subscription_writer.lock().unwrap().take();
                    }
                    "messages.sync" => send_json(
                        &mut stream,
                        response(
                            "account_accepted",
                            json!({"account_id":request["account_id"]}),
                        ),
                    ),
                    "messages.workspace" | "messages.select" => send_json(
                        &mut stream,
                        response(
                            "messaging_workspace",
                            json!({"workspace": {"location": null, "draft_conversations": [], "persistent": true}}),
                        ),
                    ),
                    "messages.previews" => {
                        let requested = request["conversation_ids"]
                            .as_array()
                            .expect("preview request conversation_ids array");
                        let messages: Vec<_> = requested
                            .iter()
                            .filter_map(|value| {
                                let id: ConversationId =
                                    serde_json::from_value(value.clone()).ok()?;
                                all_conversations
                                    .iter()
                                    .find(|conversation| conversation.id == id)
                            })
                            .map(preview_message)
                            .collect();
                        send_json(
                            &mut stream,
                            response("message_previews", json!({"messages":messages,"done":true})),
                        );
                    }
                    "messages.conversation_settings" => send_json(
                        &mut stream,
                        response(
                            "conversation_settings",
                            json!({"settings":settings.lock().unwrap().values().cloned().collect::<Vec<_>>()}),
                        ),
                    ),
                    "messages.save_conversation_settings" => {
                        let mut setting = request["settings"].clone();
                        let key = setting["conversation_id"].to_string();
                        let mut current = settings.lock().unwrap();
                        let revision = current
                            .get(&key)
                            .and_then(|setting| setting["revision"].as_u64())
                            .unwrap_or(0);
                        if setting["revision"].as_u64() != Some(revision) {
                            send_json(
                                &mut stream,
                                response(
                                    "error",
                                    json!({"code":"draft_conflict","message":"Conversation settings changed"}),
                                ),
                            );
                        } else {
                            setting["revision"] = json!(
                                current
                                    .values()
                                    .filter_map(|setting| setting["revision"].as_u64())
                                    .max()
                                    .unwrap_or(0)
                                    + 1
                            );
                            current.insert(key, setting.clone());
                            send_json(
                                &mut stream,
                                response(
                                    "conversation_settings_updated",
                                    json!({"settings":setting}),
                                ),
                            );
                            if let Some(writer) = subscription_writer.lock().unwrap().as_mut() {
                                send_json(
                                    writer,
                                    response(
                                        "conversation_settings_updated",
                                        json!({"settings":setting}),
                                    ),
                                );
                            }
                        }
                    }
                    "messages.draft" => {
                        let conversation_id = request["conversation_id"].clone();
                        let key = conversation_id.to_string();
                        let draft = drafts.lock().unwrap().get(&key).cloned().unwrap_or_else(|| json!({"conversation_id":conversation_id,"text":"","reply_to":null,"revision":0}));
                        send_json(
                            &mut stream,
                            response("message_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.save_draft" => {
                        let mut draft = request["draft"].clone();
                        draft["revision"] = json!(draft["revision"].as_u64().unwrap_or(0) + 1);
                        drafts
                            .lock()
                            .unwrap()
                            .insert(draft["conversation_id"].to_string(), draft.clone());
                        send_json(
                            &mut stream,
                            response("message_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.attachment_draft" => {
                        let conversation_id = request["conversation_id"].clone();
                        let key = conversation_id.to_string();
                        let draft = attachment_drafts
                            .lock()
                            .unwrap()
                            .get(&key)
                            .cloned()
                            .unwrap_or_else(|| json!({"conversation_id":conversation_id,"attachment":null,"revision":0}));
                        send_json(
                            &mut stream,
                            response("message_attachment_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.attachment_send" => {
                        let key = request["conversation_id"].to_string();
                        let mut saved = attachment_drafts.lock().unwrap();
                        let mut draft = saved.get(&key).unwrap().clone();
                        if draft["revision"] != request["revision"] {
                            send_json(
                                &mut stream,
                                response(
                                    "error",
                                    json!({"code":"draft_conflict","message":"Draft changed"}),
                                ),
                            );
                            return;
                        }
                        if request["resolve"].as_bool().unwrap_or(false) {
                            let operation = outgoing
                                .lock()
                                .unwrap()
                                .get(request["operation_id"].as_str().unwrap())
                                .unwrap()
                                .clone();
                            if operation["outcome"]["provider"] == "sent" {
                                draft["attachment"] = Value::Null;
                                draft["queued_attachments"] = json!([]);
                            } else if operation["outcome"] == "unknown"
                                || operation["outcome"] == "rejected"
                                || operation["outcome"]["provider"].is_object()
                            {
                            } else {
                                send_json(
                                    &mut stream,
                                    response(
                                        "error",
                                        json!({"code":"invalid_messaging_command","message":"Send unresolved"}),
                                    ),
                                );
                                return;
                            }
                            draft["pending_operation"] = Value::Null;
                            draft["pending_caption"] = Value::Null;
                        } else {
                            draft["pending_operation"] = request["operation_id"].clone();
                            draft["pending_caption"] = request["caption"].clone();
                        }
                        draft["revision"] = json!(draft["revision"].as_u64().unwrap() + 1);
                        saved.insert(key, draft.clone());
                        send_json(
                            &mut stream,
                            response("message_attachment_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.save_attachment_draft" => {
                        let conversation_id = request["conversation_id"].clone();
                        let key = conversation_id.to_string();
                        let mut saved = attachment_drafts.lock().unwrap();
                        let current = saved.get(&key).cloned().unwrap_or_else(|| {
                            json!({"conversation_id":conversation_id,"attachment":null,"revision":0})
                        });
                        if current["revision"].as_u64().unwrap_or(0)
                            != request["revision"].as_u64().unwrap_or(0)
                        {
                            send_json(
                                &mut stream,
                                response(
                                    "error",
                                    json!({"code":"draft_conflict","message":"Attachment draft changed"}),
                                ),
                            );
                            return;
                        }
                        let mut sources = Vec::new();
                        if let Some(file_url) = request["file_url"].as_str() {
                            sources.push(json!({"file_url":file_url,"mime":request["mime"]}));
                        }
                        sources.extend(
                            request["queued_files"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default(),
                        );
                        let mut parts = Vec::new();
                        for (index, source_input) in sources.iter().enumerate() {
                            let file_url = source_input["file_url"].as_str().unwrap();
                            let source = gtk::gio::File::for_uri(file_url)
                                .path()
                                .expect("fixture attachment URL is local");
                            let basename = source.file_name().expect("fixture file has a basename");
                            let directory = attachment_staging.join(format!(
                                "{}-{}-{}-{}",
                                request["conversation_id"]["account_id"]
                                    .as_str()
                                    .unwrap_or("account"),
                                request["conversation_id"]["local_id"]
                                    .as_str()
                                    .unwrap_or("conversation"),
                                request["revision"].as_u64().unwrap_or(0),
                                index
                            ));
                            std::fs::create_dir_all(&directory)
                                .expect("create private attachment draft staging directory");
                            let staged = directory.join(basename);
                            std::fs::copy(&source, &staged)
                                .expect("copy fixture attachment into private staging");
                            let metadata = std::fs::metadata(&staged)
                                .expect("read private staged attachment metadata");
                            parts.push(json!({
                                "local_id":"fixture-attachment-draft",
                                "mime":source_input["mime"],
                                "name":basename.to_string_lossy(),
                                "size_bytes":metadata.len(),
                                "staged_path":staged.to_string_lossy()
                            }));
                        }
                        let attachment = if parts.is_empty() {
                            Value::Null
                        } else {
                            parts.remove(0)
                        };
                        let draft = json!({
                            "conversation_id":conversation_id,
                            "attachment":attachment, "queued_attachments":parts,
                            "revision":current["revision"].as_u64().unwrap_or(0) + 1
                        });
                        saved.insert(key, draft.clone());
                        send_json(
                            &mut stream,
                            response("message_attachment_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.history" => send_json(&mut stream, {
                        if request["conversation_id"]["local_id"] == "scroll-history" {
                            let older = request["cursor"].as_str() == Some("older-50");
                            if older {
                                thread::sleep(Duration::from_millis(120));
                            }
                            let start = if older { 0 } else { 50 };
                            let messages: Vec<_> = (start..start + 50).map(|index| json!({
                                    "id":{"conversation_id":request["conversation_id"],"local_id":format!("history-{index:03}")},
                                    "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
                                    "transport":"rcs","sent_at":1794400000000000i64 + index as i64,
                                    "text":format!("History message {index:03}\nA second line with enough text to make each row occupy visible space.\nA third line keeps the conversation taller than the viewport."),
                                    "attachments":[],"reply_to":null,"reactions":[],"deleted":false
                                })).collect();
                            response(
                                "history",
                                json!({"conversation_id":request["conversation_id"],"messages":messages,"cursor_next":if older { Value::Null } else { json!("older-50") }}),
                            )
                        } else {
                            response(
                                "history",
                                json!({"conversation_id":request["conversation_id"],"messages":[
                                {"id":{"conversation_id":conversation.id,"local_id":"m1"},"sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"transport":"rcs","sent_at":1794406200000000i64,"text":"Hey! Are we still on for Saturday?","attachments":[],"reply_to":null,"reactions":[{"emoji":"👍","participant_ids":["alex"],"count":1}],"deleted":false},
                                {"id":{"conversation_id":conversation.id,"local_id":"m2"},"sender":{"local_id":"self","display_name":"You","address":null,"is_self":true},"transport":"rcs","sent_at":1794406500000000i64,"text":"Absolutely. I found a little place near the river that looks great. We could meet there around noon, grab lunch, and walk along the trail if the weather holds.","attachments":[],"reply_to":null,"reactions":[],"deleted":false},
                                {"id":{"conversation_id":conversation.id,"local_id":"m3"},"sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"transport":"rcs","sent_at":1794406800000000i64,"text":"Perfect, send me the name when you get a chance.","attachments":[],"reply_to":{"conversation_id":conversation.id,"local_id":"m1"},"reactions":[],"deleted":false},
                                {"id":{"conversation_id":conversation.id,"local_id":"m4"},"sender":{"local_id":"self","display_name":"You","address":null,"is_self":true},"transport":"rcs","sent_at":1794407100000000i64,"text":"Will do. It's called Riverside Market. I'll send you the address shortly.","attachments":[],"reply_to":null,"reactions":[],"deleted":false}
                                ,{"id":{"conversation_id":conversation.id,"local_id":"m5"},"sender":{"local_id":"self","display_name":"You","address":null,"is_self":true},"transport":"rcs","sent_at":1794407160000000i64,"text":"The entrance is on Water Street, just past the old brick station. Here’s the map with the route and opening hours: https://example.test/riverside-market?day=saturday&time=12%3A00. We can meet outside if it’s busy.","attachments":[{"local_id":"map-image","mime":null,"name":"route.heic","size_bytes":null,"staged_path":staged_path},{"local_id":"market-photo","mime":"image/heic","name":"market-photo.heic","size_bytes":null,"staged_path":staged_path}],"reply_to":null,"reactions":[],"deleted":false}
                            ],"cursor_next":null}),
                            )
                        }
                    }),
                    "messages.search" => {
                        let message_id =
                            json!({"conversation_id":conversation.id,"local_id":"message-1"});
                        let hit = json!({"message_id":message_id,"snippet":"Found in saved history","sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"sent_at":1});
                        send_json(
                            &mut stream,
                            response(
                                "message_search",
                                json!({"hits":[hit, {"message_id":{"conversation_id":conversation.id,"local_id":"message-2"},"snippet":"Another saved term in context","sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"sent_at":2}],"has_more":false}),
                            ),
                        );
                    }
                    "messages.search_conversation" => {
                        let conversation_id = request["conversation_id"].clone();
                        let offset = request["offset"].as_u64().unwrap_or(0);
                        let hits = if conversation_id["local_id"] == "thread-1"
                            && !request["query"].as_str().unwrap_or("").trim().is_empty()
                        {
                            match offset {
                                0 => vec![json!({
                                    "message_id":{"conversation_id":conversation_id,"local_id":"m1"},
                                    "snippet":"Hey! Are we still on for Saturday?",
                                    "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
                                    "sent_at":1794406200000000i64
                                })],
                                25 => vec![json!({
                                    "message_id":{"conversation_id":conversation_id,"local_id":"m3"},
                                    "snippet":"Perfect, send me the name when you get a chance.",
                                    "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
                                    "sent_at":1794406800000000i64
                                })],
                                _ => Vec::new(),
                            }
                        } else {
                            Vec::new()
                        };
                        let has_more = conversation_id["local_id"] == "thread-1"
                            && offset == 0
                            && !request["query"].as_str().unwrap_or("").trim().is_empty();
                        send_json(
                            &mut stream,
                            response("message_search", json!({"hits":hits,"has_more":has_more})),
                        );
                    }
                    "messages.context"
                        if request["message_id"]["conversation_id"]["local_id"]
                            == "scroll-history" =>
                    {
                        let id = request["message_id"]["conversation_id"].clone();
                        let messages: Vec<_> = (50..60).map(|index| json!({
                            "id":{"conversation_id":id,"local_id":format!("history-{index:03}")},
                            "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
                            "transport":"rcs","sent_at":1794400000000000i64 + index as i64,
                            "text":format!("History message {index:03}\nA second line with enough text to make each row occupy visible space.\nA third line keeps the conversation taller than the viewport."),
                            "attachments":[],"reply_to":null,"reactions":[],"deleted":false
                        })).collect();
                        send_json(
                            &mut stream,
                            response(
                                "message_context",
                                json!({"conversation_id":id,"messages":messages,"done":true,"cursor_next":"older-50"}),
                            ),
                        );
                    }
                    "messages.context" => {
                        let message_id = request["message_id"].clone();
                        if message_id["local_id"] == "stale-target" {
                            send_json(
                                &mut stream,
                                response(
                                    "error",
                                    json!({"code":"unknown_message","message":"Original message unavailable"}),
                                ),
                            );
                            return;
                        }
                        if request["refresh"] == true && message_id["local_id"] == "m3" {
                            let message = json!({"id":message_id,"sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"transport":"rcs","sent_at":1794406800000000i64,"text":"Perfect, send me the name when you get a chance.","attachments":[],"reply_to":{"conversation_id":conversation.id,"local_id":"m1"},"reactions":[],"deleted":false});
                            send_json(
                                &mut stream,
                                response(
                                    "message_context",
                                    json!({"conversation_id":conversation.id,"messages":[message],"done":true}),
                                ),
                            );
                            return;
                        }
                        if message_id["local_id"] == "m0" {
                            thread::sleep(Duration::from_millis(500));
                        }
                        let body = if message_id["local_id"] == "m1" {
                            "Hey! Are we still on for Saturday?"
                        } else {
                            "Found in saved history"
                        };
                        let message = json!({"id":message_id,"sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},"transport":"rcs","sent_at":1,"text":body,"attachments":[],"reply_to":null,"reactions":[],"deleted":false});
                        send_json(
                            &mut stream,
                            response(
                                "message_context",
                                json!({"conversation_id":conversation.id,"messages":[message],"done":true}),
                            ),
                        );
                    }
                    "messages.media" => send_json(
                        &mut stream,
                        response(
                            "message_media",
                            json!({
                                "conversation_id":conversation.id,
                                "messages":[{
                                    "id":{"conversation_id":conversation.id,"local_id":"m5"},
                                    "sender":{"local_id":"self","display_name":"You","address":null,"is_self":true},
                                    "transport":"rcs","sent_at":1794407160000000i64,
                                    "text":"The entrance is on Water Street.",
                                    "attachments":[
                                        {"local_id":"map-image","mime":null,"name":"route.heic","size_bytes":null,"staged_path":staged_path},
                                        {"local_id":"market-photo","mime":"image/heic","name":"market-photo.heic","size_bytes":null,"staged_path":staged_path},
                                        {"local_id":"unavailable-code","mime":"text/x-c++src","name":"notes.cc","size_bytes":12,"staged_path":null},
                                        {"local_id":"unavailable-video","mime":"video/mp4","name":"missing-clip.mp4","size_bytes":null,"staged_path":null}
                                    ],
                                    "reply_to":null,"reactions":[],"deleted":false
                                }],
                                "has_more":false,"done":true
                            }),
                        ),
                    ),
                    "messages.send_file" | "messages.send_files" => {
                        if fail_send.swap(false, Ordering::SeqCst) {
                            send_json(
                                &mut stream,
                                response(
                                    "error",
                                    json!({"code":"send_outcome_unknown","message":"Fixture send outcome unknown"}),
                                ),
                            );
                        } else {
                            let operation_id = format!(
                                "op-fixture-{}",
                                requests
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .filter(|request| is_media_send(request))
                                    .count()
                            );
                            let operation = json!({"id":operation_id,"conversation_id":request["conversation_id"],"kind":"media","created_at":1,"updated_at":1,"outcome":{"provider":"accepted"},"message_id":null});
                            outgoing
                                .lock()
                                .unwrap()
                                .insert(operation_id.clone(), operation.clone());
                            send_json(
                                &mut stream,
                                response("message_accepted", json!({"request_id":operation_id})),
                            );
                            if let Some(writer) = subscription_writer.lock().unwrap().as_mut() {
                                send_json(
                                    writer,
                                    response("outgoing_operation", json!({"operation":operation})),
                                );
                            }
                        }
                    }
                    "messages.react" | "messages.unreact" => send_json(
                        &mut stream,
                        response("message_accepted", json!({"request_id":"op-fixture"})),
                    ),
                    "messages.submit_draft" => {
                        let mut draft = request["draft"].clone();
                        let key = draft["conversation_id"].to_string();
                        let operation_id = format!("op-text-{}", sent.lock().unwrap().len() + 1);
                        let text = draft["text"].as_str().unwrap_or("").to_owned();
                        sent.lock().unwrap().push(text);
                        draft["revision"] = json!(draft["revision"].as_u64().unwrap_or(0) + 1);
                        draft["pending_operation"] = json!(operation_id);
                        drafts.lock().unwrap().insert(key, draft.clone());
                        let uncertain = fail_send.swap(false, Ordering::SeqCst);
                        let operation = json!({"id":operation_id,"conversation_id":draft["conversation_id"],"kind":"text","created_at":1,"updated_at":1,"outcome":if uncertain { json!("unknown") } else { json!({"provider":"accepted"}) },"message_id":null});
                        outgoing
                            .lock()
                            .unwrap()
                            .insert(operation_id.clone(), operation.clone());
                        if uncertain {
                            disconnect_subscription.store(true, Ordering::SeqCst);
                        } else {
                            send_json(
                                &mut stream,
                                response("message_accepted", json!({"request_id":operation_id})),
                            );
                            if let Some(writer) = subscription_writer.lock().unwrap().as_mut() {
                                send_json(
                                    writer,
                                    response("outgoing_operation", json!({"operation":operation})),
                                );
                            }
                        }
                    }
                    "messages.resolve_draft_send" => {
                        let mut draft = request["draft"].clone();
                        let operation = outgoing
                            .lock()
                            .unwrap()
                            .get(draft["pending_operation"].as_str().unwrap())
                            .unwrap()
                            .clone();
                        assert_ne!(operation["outcome"], json!({"provider":"accepted"}));
                        draft["pending_operation"] = Value::Null;
                        draft["revision"] = json!(draft["revision"].as_u64().unwrap() + 1);
                        if operation["outcome"]["provider"] == "sent" {
                            draft["text"] = json!("");
                            draft["reply_to"] = Value::Null;
                        }
                        drafts
                            .lock()
                            .unwrap()
                            .insert(draft["conversation_id"].to_string(), draft.clone());
                        send_json(
                            &mut stream,
                            response("message_draft", json!({"draft":draft})),
                        );
                    }
                    "messages.read" | "messages.typing" => send_json(
                        &mut stream,
                        response(
                            "conversation_accepted",
                            json!({"conversation_id":conversation.id}),
                        ),
                    ),
                    "messages.archive_conversation"
                    | "messages.delete"
                    | "messages.delete_conversation"
                    | "messages.open" => send_json(
                        &mut stream,
                        response("message_accepted", json!({"request_id": "fake-op"})),
                    ),
                    "contacts.list" => send_json(
                        &mut stream,
                        response(
                            "contacts",
                            json!({"contacts":[{
                                "device_id":"android:gui-test",
                                "local_id":"alex-contact",
                                "display_name":"Alex Example",
                                "phones":["+1 (312) 555-0100"],
                                "emails":[],
                                "photo":photo_base64
                            },{
                                "device_id":"android:gui-test",
                                "local_id":"jordan-contact",
                                "display_name":"Jordan Lee",
                                "phones":[],
                                "emails":["jordan@example.test"],
                                "photo":glib::base64_encode(include_bytes!("../../../../tests/fixtures/images/sample.png")).to_string()
                            }]}),
                        ),
                    ),
                    _ => panic!("unexpected fake IPC request: {method}"),
                }
            });
        }
    })
}
