use super::*;

pub(super) async fn ingest_event(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    hub: &MessagingHub,
    seen: &mut HashSet<String>,
    event: HelperEvent,
) {
    match event {
        HelperEvent::Hello { .. } => {}
        HelperEvent::Account {
            account,
            label,
            connected,
            authenticated,
        } => {
            seen.insert(account.clone());
            match normalize_account(&account, &label, connected, authenticated) {
                Ok(record) => {
                    let id = record.id.clone();
                    if !connected || !authenticated {
                        clear_account_typing(state, events, &id);
                    }
                    let previous = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .account(&id)
                        .cloned();
                    let known = previous.is_some();
                    let came_online = connected
                        && authenticated
                        && previous
                            .as_ref()
                            .is_none_or(|record| !record.connected || !record.authenticated);
                    let change = if known {
                        MessagingAccountEvent::Updated(record)
                    } else {
                        MessagingAccountEvent::Added(record)
                    };
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Account(change)),
                    );
                    if came_online {
                        hub.schedule_catchup(id.clone()).await;
                    }
                    if !known {
                        // Fresh account (e.g. just logged in): ask the helper
                        // for its authoritative state now; session-start
                        // catch-up only covered previously known accounts.
                        let _ = hub
                            .fire(HelperCommand::Sync {
                                account: id.as_str().into(),
                            })
                            .await;
                    }
                }
                Err(error) => warn!(%error, "dropping invalid account record"),
            }
        }
        HelperEvent::AccountRemoved { account } => {
            let workspace = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_workspace
                .clone();
            if workspace.remove_account(account.clone()).await.is_err() {
                warn!("could not remove local messaging workspace data");
            }
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive.remove(account.clone(), None).await.is_err()
            {
                warn!("could not remove archived messaging data");
            }

            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Account(MessagingAccountEvent::Removed(
                    MessagingAccountId::new(account),
                ))),
            );
            if let Err(error) = crate::outgoing::persist(state).await {
                warn!(%error, "could not persist outgoing account removal");
            }
        }
        HelperEvent::Pairing { account, prompt } => {
            if prompt.len() > 512 {
                warn!("dropping oversized pairing prompt");
                return;
            }
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Pairing(PairingPrompt {
                    account_id: MessagingAccountId::new(account),
                    prompt,
                })),
            );
        }
        HelperEvent::Conversations {
            account,
            conversations,
            full,
            generation,
        } => {
            if full && generation.is_none() {
                warn!("dropping conversation snapshot without generation");
                return;
            }
            let account_id = MessagingAccountId::new(account.clone());
            let mut announced = HashSet::new();
            for wire in conversations {
                match normalize_conversation(&account_id, wire) {
                    Ok(mut record) => {
                        let id = record.id.clone();
                        announced.insert(id.local_id.clone());
                        let previous = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&id)
                            .cloned();
                        let change = if let Some(previous) = previous {
                            // Conversation metadata does not attest that an older
                            // history page is exhausted. Only page events replace
                            // the daemon's normalized history position.
                            record.cursor = previous.cursor;
                            ConversationEvent::Updated(record)
                        } else {
                            ConversationEvent::Added(record)
                        };
                        hub.note_live_conversation(&account, &id.local_id).await;
                        apply_backend_event(
                            state,
                            events,
                            StateEvent::Messaging(MessagingEvent::Conversation(change)),
                        );
                    }
                    Err(error) => warn!(%error, "dropping invalid conversation record"),
                }
            }
            // Reconcile removals only against a complete set. Intermediate
            // generation chunks merge; reconciling them would briefly
            // remove threads that arrive in later chunks and destroy
            // their cached messages, reads, and statuses.
            match (generation, full) {
                (Some(generation), false) => {
                    if !hub
                        .accumulate_conversations(&account, generation, announced.clone())
                        .await
                    {
                        reconcile_against(state, events, &account_id, &announced).await;
                    }
                }
                (Some(generation), true) => {
                    match hub
                        .close_conversations(&account, generation, announced.clone())
                        .await
                    {
                        Some(keep) => {
                            reconcile_against(state, events, &account_id, &keep).await;
                        }
                        None => {
                            reconcile_against(state, events, &account_id, &announced).await;
                        }
                    }
                }
                (None, _) => {}
            }
            {
                let id = MessagingAccountId::new(account.clone());
                let first_inventory = hub.inner.inventory_ready.lock().await.insert(id.clone());
                let online = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .account(&id)
                    .is_some_and(|record| record.connected && record.authenticated);
                if online && (first_inventory || full) {
                    hub.schedule_catchup(id).await;
                }
            }
        }
        HelperEvent::ConversationRemoved {
            account,
            conversation,
        } => {
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive
                    .remove(account.clone(), Some(conversation.clone()))
                    .await
                    .is_err()
            {
                warn!("could not remove archived messaging data");
            }

            hub.note_removed_conversation(&account, &conversation).await;
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Conversation(ConversationEvent::Removed(
                    ConversationId::new(MessagingAccountId::new(account), conversation),
                ))),
            );
        }
        HelperEvent::MessageLookup {
            account,
            conversation,
            message,
            fetch_id,
        } => {
            let target = hub
                .inner
                .message_lookups
                .lock()
                .await
                .iter()
                .find(|(_, lookup)| lookup.fetch_id == fetch_id)
                .map(|(id, _)| id.clone());
            let Some(target) = target else {
                return;
            };
            let normalized = if target.conversation_id.account_id.as_str() != account
                || target.conversation_id.local_id != conversation
            {
                Err(())
            } else if let Some(wire) = message {
                normalize_message(&target.conversation_id, scrub_staged_paths(wire))
                    .map_err(|_| ())
                    .and_then(|mut message| {
                        if message.id != target {
                            return Err(());
                        }
                        if let Some(conversation) = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&target.conversation_id)
                        {
                            resolve_sender(&mut message, conversation);
                        }
                        Ok(Some(message))
                    })
            } else {
                Ok(None)
            };
            if let Ok(Some(message)) = &normalized {
                let loaded = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .message(&message.id)
                    .is_some();
                if loaded {
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Message(MessageEvent::Updated(
                            message.clone(),
                        ))),
                    );
                }
                let archive = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .message_archive
                    .clone();
                if let Some(archive) = archive {
                    let _ = archive.merge(vec![message.clone()]).await;
                }
            }
            let mut lookups = hub.inner.message_lookups.lock().await;
            if lookups
                .get(&target)
                .is_some_and(|lookup| lookup.fetch_id == fetch_id)
                && let Some(lookup) = lookups.remove(&target)
            {
                let _ = lookup.result.send(Some(normalized));
            }
        }
        HelperEvent::Messages {
            account,
            conversation,
            messages,
            full,
            cursor_next,
            page_complete,
            generation,
            fetch_id,
        } => {
            if full && generation.is_none() {
                warn!("dropping message snapshot without generation");
                return;
            }
            let conversation_id = ConversationId::new(
                MessagingAccountId::new(account.clone()),
                conversation.clone(),
            );
            // Helper cursors contain backend-private relay details. Public
            // paging uses the oldest normalized message id; the helper can
            // recover its private timestamp from its own cache.
            let mut normalized = Vec::with_capacity(messages.len());
            for wire in messages {
                let wire = scrub_staged_paths(wire);
                match normalize_message(&conversation_id, wire) {
                    Ok(mut message) => {
                        if let Some(conversation) = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&conversation_id)
                            .cloned()
                        {
                            resolve_sender(&mut message, &conversation);
                        }
                        normalized.push(message);
                    }
                    Err(error) => warn!(%error, "dropping invalid message record"),
                }
            }
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = &archive
                && archive.merge(normalized.clone()).await.is_err()
            {
                warn!("could not archive message updates");
            }
            // The public cursor comes from the complete accumulated page:
            // only the closing chunk carries `cursor_next`, but older
            // chunks hold older messages. Accumulation is scoped to
            // real pages: an open generation, a page boundary, or an
            // outstanding fetch whose id matches this event. Ordinary
            // live traffic must not move it, and neither may one
            // fetch's pages contaminate another's.
            let expected = hub.expected_fetch(&account, &conversation).await;
            let fetch_matches = match (expected, fetch_id) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            };
            let is_page = generation.is_some()
                || cursor_next
                    .as_deref()
                    .is_some_and(|cursor| !cursor.is_empty())
                || page_complete
                || fetch_matches;
            let archive_page = if archive.is_some() && fetch_matches {
                let key = (account.clone(), conversation.clone(), fetch_id);
                let mut pages = hub.inner.archive_pages.lock().await;
                let page = pages.entry(key.clone()).or_insert_with(|| Some(Vec::new()));
                if let Some(records) = page {
                    records.extend(normalized.iter().cloned());
                    if records.len() > 100 {
                        *page = None;
                    }
                }
                if page_complete {
                    pages.remove(&key).flatten()
                } else {
                    None
                }
            } else {
                None
            };
            if is_page {
                let floor_points: Vec<(Option<i64>, String)> = normalized
                    .iter()
                    .map(|message| (message.sent_at, message.id.local_id.clone()))
                    .collect();
                let floor_key = if fetch_matches { fetch_id } else { None };
                hub.accumulate_page_floor(&account, &conversation, floor_key, &floor_points)
                    .await;
            }
            let public_cursor = match cursor_next.filter(|cursor| !cursor.is_empty()) {
                Some(_) => {
                    let floor_key = if fetch_matches { fetch_id } else { None };
                    hub.take_page_floor(&account, &conversation, floor_key)
                        .await
                }
                None => {
                    if page_complete {
                        let floor_key = if fetch_matches { fetch_id } else { None };
                        hub.take_page_floor(&account, &conversation, floor_key)
                            .await;
                    }
                    None
                }
            };
            if let (Some(archive), Some(page)) = (&archive, archive_page) {
                let before = hub
                    .inner
                    .fetches
                    .lock()
                    .await
                    .get(&(account.clone(), conversation.clone()))
                    .filter(|(id, _, _, _)| Some(*id) == fetch_id)
                    .and_then(|(_, _, cursor, _)| cursor.clone());
                if archive
                    .store_page(conversation_id.clone(), before, page, public_cursor.clone())
                    .await
                    .is_err()
                {
                    warn!("could not archive completed history page");
                }
            }
            let conversation_record = {
                state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .conversation(&conversation_id)
                    .cloned()
            };
            let refresh_inside_window = !full
                && public_cursor.as_deref().is_some_and(|cursor| {
                    state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .history_cursor_is_inside_window(&conversation_id, cursor)
                });
            if let Some(mut record) = conversation_record {
                // Only page events move the history cursor. A live
                // message carries no cursor_next and must not clear
                // the older-history position readers depend on.
                // Refreshing a newer subset does not replace the older
                // boundary of the retained window, including known exhaustion.
                if is_page && !refresh_inside_window {
                    record.cursor = public_cursor;
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Conversation(
                            ConversationEvent::Updated(record),
                        )),
                    );
                }
            }
            // Windows reconcile removals only against a complete set, for
            // the same reason as conversation lists: reconciling an
            // intermediate chunk would drop messages that arrive later.
            match (generation, full) {
                (Some(generation), true) => {
                    let announced: HashSet<String> = normalized
                        .iter()
                        .map(|message| message.id.local_id.clone())
                        .collect();
                    merge_messages(state, events, &conversation_id, normalized);
                    for id in &announced {
                        hub.note_live_message(&account, &conversation, id).await;
                    }
                    match hub
                        .close_window(&account, &conversation, generation, announced.clone())
                        .await
                    {
                        Some(keep) => {
                            let keep: std::collections::BTreeSet<String> =
                                keep.into_iter().collect();
                            let outcome = state
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .messaging_mut()
                                .prune_window(&conversation_id, &keep);
                            publish_outcome(state, events, outcome).await;
                            if let Err(error) = crate::messaging_cache::persist(state) {
                                warn!(%error, "could not persist messaging cache");
                            }
                        }
                        None => {
                            // No matching open generation: this chunk is
                            // the only authoritative set available.
                            let keep: std::collections::BTreeSet<String> =
                                announced.into_iter().collect();
                            let outcome = state
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .messaging_mut()
                                .prune_window(&conversation_id, &keep);
                            publish_outcome(state, events, outcome).await;
                            if let Err(error) = crate::messaging_cache::persist(state) {
                                warn!(%error, "could not persist messaging cache");
                            }
                        }
                    }
                }
                (Some(generation), false) => {
                    let announced: HashSet<String> = normalized
                        .iter()
                        .map(|message| message.id.local_id.clone())
                        .collect();
                    merge_messages(state, events, &conversation_id, normalized);
                    if !hub
                        .accumulate_window(&account, &conversation, generation, announced)
                        .await
                    {
                        state
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging_mut()
                            .sort_window(&conversation_id);
                    }
                }
                (None, _) => {
                    for message in &normalized {
                        hub.note_live_message(&account, &conversation, &message.id.local_id)
                            .await;
                    }
                    merge_messages(state, events, &conversation_id, normalized);
                    state
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging_mut()
                        .sort_window(&conversation_id);
                }
            }
            if page_complete && is_page {
                let fetched_limit =
                    hub.inner
                        .fetches
                        .lock()
                        .await
                        .get(&(account.clone(), conversation.clone()))
                        .filter(|(id, _, _, _)| Some(*id) == fetch_id)
                        .map_or(100, |(_, limit, _, _)| *limit) as usize;
                state
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging_mut()
                    .mark_history_loaded(&conversation_id, fetched_limit);
                if let Err(error) = crate::messaging_cache::persist(state) {
                    warn!(%error, "could not persist completed history page");
                }
            }
            if page_complete {
                hub.complete_fetch(&account, &conversation, fetch_id).await;
            }
        }
        HelperEvent::MessageRemoved {
            account,
            conversation,
            message,
        } => {
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive
                    .remove_message(MessageId::new(
                        ConversationId::new(
                            MessagingAccountId::new(account.clone()),
                            conversation.clone(),
                        ),
                        message.clone(),
                    ))
                    .await
                    .is_err()
            {
                warn!("could not remove archived messaging data");
            }

            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Message(MessageEvent::Removed(
                    MessageId::new(
                        ConversationId::new(MessagingAccountId::new(account), conversation),
                        message,
                    ),
                ))),
            );
        }
        HelperEvent::SendStatus {
            request_id,
            account,
            conversation,
            message,
            status,
        } => {
            let operation = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .outgoing(&request_id)
                .cloned();
            if let Some(operation) = operation
                && operation.conversation_id.account_id.as_str() == account
                && operation.conversation_id.local_id == conversation
                && message.as_ref().is_none_or(|id| {
                    !id.is_empty()
                        && id.len() <= handover_core::messaging::MAX_ID_LEN
                        && !id.chars().any(char::is_control)
                        && operation
                            .message_id
                            .as_ref()
                            .is_none_or(|known| known.local_id == *id)
                })
            {
                if status == "unknown" {
                    crate::outgoing::update(
                        state,
                        events,
                        &request_id,
                        handover_core::OutgoingOutcome::Unknown,
                        None,
                    );
                } else if let Ok(status) = parse_status(&status) {
                    let message_id =
                        message.map(|id| MessageId::new(operation.conversation_id, id));
                    crate::outgoing::update(
                        state,
                        events,
                        &request_id,
                        handover_core::OutgoingOutcome::Provider(status),
                        message_id,
                    );
                }
            }
        }
        HelperEvent::Status {
            account,
            conversation,
            message,
            status,
        } => match parse_status(&status) {
            Ok(parsed) => {
                let message_id = MessageId::new(
                    ConversationId::new(MessagingAccountId::new(&account), &conversation),
                    &message,
                );
                let operations = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .snapshot_outgoing();
                for operation in operations {
                    if operation.message_id.as_ref() == Some(&message_id) {
                        crate::outgoing::update(
                            state,
                            events,
                            &operation.id,
                            handover_core::OutgoingOutcome::Provider(parsed.clone()),
                            Some(message_id.clone()),
                        );
                    }
                }
                apply_backend_event(
                    state,
                    events,
                    StateEvent::Messaging(MessagingEvent::Status(MessageStatusUpdate {
                        message_id: MessageId::new(
                            ConversationId::new(MessagingAccountId::new(account), conversation),
                            message,
                        ),
                        status: parsed,
                    })),
                );
            }
            Err(error) => warn!(%error, "dropping unknown message status"),
        },
        HelperEvent::Diagnostic { code } => {
            // The contract admits only fixed enum values, never helper text.
            tracing::info!(?code, "messaging helper diagnostic");
        }
        HelperEvent::Typing {
            account,
            conversation,
            participants,
        } => {
            if participants.len() > 256 {
                warn!("dropping oversized typing update");
                return;
            }
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Typing(TypingState {
                    conversation_id: ConversationId::new(
                        MessagingAccountId::new(account),
                        conversation,
                    ),
                    participant_ids: participants,
                })),
            );
        }
        HelperEvent::Read {
            account,
            conversation,
            last_read_message,
            unread,
        } => {
            let conversation_id =
                ConversationId::new(MessagingAccountId::new(account), conversation);
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Read(ReadState {
                    conversation_id: conversation_id.clone(),
                    last_read_message_id: last_read_message
                        .map(|local_id| MessageId::new(conversation_id, local_id)),
                    unread,
                })),
            );
        }
        HelperEvent::CommandResult {
            request_id,
            ok,
            error,
        } => {
            hub.complete_request(
                &request_id,
                ok.then_some(()).ok_or_else(|| error.unwrap_or_default()),
            )
            .await;
        }
        HelperEvent::Error { message, fetch_id } => {
            // Helper text may contain credentials or message content. Keep
            // only stable metadata in the journal.
            // Match only fixed native diagnostics; never journal arbitrary helper text.
            let category = helper_error_category(&message);
            warn!(
                category,
                error_len = message.len(),
                "messaging helper error"
            );
            if let Some(fetch_id) = fetch_id {
                hub.inner
                    .message_lookups
                    .lock()
                    .await
                    .retain(|_, lookup| lookup.fetch_id != fetch_id);
                hub.fail_fetch(fetch_id).await;
            }
        }
    }
}

pub(super) fn helper_error_category(message: &str) -> &'static str {
    match message {
        "native receive ended (session_protocol)" => "session_protocol",
        "native receive ended (session_expired)" => "session_expired",
        "native receive ended (invalid_origin)" => "invalid_origin",
        "native receive ended (invalid_frame)" => "invalid_frame",
        "native receive ended (invalid_bootstrap)" => "invalid_bootstrap",
        "native receive ended (invalid_endpoint)" => "invalid_endpoint",
        "native receive ended (no_pending_registration)" => "no_pending_registration",
        "native receive ended (registration_account_mismatch)" => "registration_account_mismatch",
        "native receive ended (session_store_failed)" => "session_store_failed",
        "native receive ended (ambiguous_registration)" => "ambiguous_registration",
        "native receive ended (daemon_unavailable)" => "daemon_unavailable",
        "native receive ended (registration_renewal_due)" => "registration_renewal_due",
        "native receive ended (receive_failed)" => "receive_failed",
        "native receive ended (no_eligible_phone)" => "no_eligible_phone",
        "native receive ended (ambiguous_phone)" => "ambiguous_phone",
        "native receive ended (pairing_failed)" => "pairing_failed",
        "native receive ended (network)" => "network",
        "native receive ended (http_error)" => "http_error",
        "native receive ended (response_too_large)" => "response_too_large",
        "native receive ended (rpc_error)" => "rpc_error",
        "native receive ended (rpc_reason, ApiKeyInvalid)" => "rpc_api_key_invalid",
        "native receive ended (rpc_reason, ApiKeyServiceBlocked)" => "rpc_api_key_service_blocked",
        "native receive ended (rpc_reason, ApiKeyHttpReferrerBlocked)" => {
            "rpc_api_key_http_referrer_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyIpAddressBlocked)" => {
            "rpc_api_key_ip_address_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyAndroidAppBlocked)" => {
            "rpc_api_key_android_app_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyIosAppBlocked)" => "rpc_api_key_ios_app_blocked",
        "native receive ended (rpc_reason, ConsumerInvalid)" => "rpc_consumer_invalid",
        "native receive ended (rpc_reason, ServiceDisabled)" => "rpc_service_disabled",
        "native receive ended (rpc_status, Cancelled)" => "rpc_cancelled",
        "native receive ended (rpc_status, Unknown)" => "rpc_unknown",
        "native receive ended (rpc_status, InvalidArgument)" => "rpc_invalid_argument",
        "native receive ended (rpc_status, DeadlineExceeded)" => "rpc_deadline_exceeded",
        "native receive ended (rpc_status, NotFound)" => "rpc_not_found",
        "native receive ended (rpc_status, AlreadyExists)" => "rpc_already_exists",
        "native receive ended (rpc_status, PermissionDenied)" => "rpc_permission_denied",
        "native receive ended (rpc_status, Unauthenticated)" => "rpc_unauthenticated",
        "native receive ended (rpc_status, ResourceExhausted)" => "rpc_resource_exhausted",
        "native receive ended (rpc_status, FailedPrecondition)" => "rpc_failed_precondition",
        "native receive ended (rpc_status, Aborted)" => "rpc_aborted",
        "native receive ended (rpc_status, OutOfRange)" => "rpc_out_of_range",
        "native receive ended (rpc_status, Unimplemented)" => "rpc_unimplemented",
        "native receive ended (rpc_status, Internal)" => "rpc_internal",
        "native receive ended (rpc_status, Unavailable)" => "rpc_unavailable",
        "native receive ended (rpc_status, DataLoss)" => "rpc_data_loss",
        "native receive ended (native_error)" => "native_error",
        "native receive ended (registration_failed)" => "registration_failed",
        "native receive ended (registration_not_submitted)" => "registration_not_submitted",
        "native receive ended (unexpected_response)" => "unexpected_response",
        "native receive ended (invalid_credentials)" => "invalid_credentials",
        "native receive ended (credential_store_failed)" => "credential_store_failed",
        "native receive ended (credential_store, Missing)" => "credentials_missing",
        "native receive ended (credential_store, Locked)" => "credentials_locked",
        "native receive ended (credential_store, Unavailable)" => "credentials_unavailable",
        "native receive ended (credential_store, Timeout)" => "credentials_timeout",
        "native receive ended (credential_store, Invalid)" => "credentials_invalid",
        "native receive ended (credential_store, Ambiguous)" => "credentials_ambiguous",
        "native receive ended (receive_protocol, Malformed)" => "receive_malformed",
        "native receive ended (receive_protocol, TooLarge)" => "receive_payload_limit",
        "native receive ended (receive_protocol, Backpressure)" => "receive_backpressure",
        "native receive ended (receive_protocol, MissingStatus)" => "receive_eof_without_status",
        "native receive ended (receive_protocol, Truncated)" => "receive_eof_truncated",
        "native receive ended (receive_protocol, SessionTimeout)" => "receive_session_timeout",
        "native receive ended (receive_protocol, InactivityTimeout)" => {
            "receive_inactivity_timeout"
        }
        "native receive ended (receive_protocol, InvalidEvents)" => "receive_event_shape_invalid",
        "native receive ended (receive_protocol, InvalidEnvelope)" => "receive_invalid_envelope",
        "native receive ended (receive_protocol, InvalidPairingPayload)" => {
            "receive_invalid_pairing_payload"
        }
        "native receive ended (receive_protocol, MissingPairingBody)" => {
            "receive_missing_pairing_body"
        }
        "native receive ended (receive_protocol, EncryptedPairingBody)" => {
            "receive_encrypted_pairing_body"
        }
        "native receive ended (receive_protocol, AuxiliaryPairingBody)" => {
            "receive_auxiliary_pairing_body"
        }
        "native receive ended (receive_protocol, PairingBodyTooLarge)" => {
            "receive_pairing_body_too_large"
        }
        "native receive ended (receive_protocol, InvalidIdentifiers)" => {
            "receive_invalid_identifiers"
        }
        "native receive ended (receive_protocol, TooDeep)" => "receive_too_deep",
        "native receive ended (receive_protocol, Failed)" => "receive_failed",
        "native history content unavailable" => "history_page_unavailable",
        "native receive ended (timeout)" => "receive_timeout",

        "native receive ended (session_protocol, SendModel)" => "session_protocol_send_model",
        "native receive ended (session_protocol, SendReplyEncoding)" => {
            "session_protocol_send_reply_encoding"
        }
        "native receive ended (session_protocol, SendReplyIdentity)" => {
            "session_protocol_send_reply_identity"
        }
        "native receive ended (session_protocol, MissingSendResult)" => {
            "session_protocol_missing_send_result"
        }
        "native receive ended (session_protocol, UnknownSendResult)" => {
            "session_protocol_unknown_send_result"
        }
        "native receive ended (session_protocol, ActivationTransport)" => {
            "session_protocol_activation_transport"
        }
        "native receive ended (session_protocol, UpdateModel)" => "session_protocol_update_model",
        "native receive ended (session_protocol, UpdateAuthentication)" => {
            "session_protocol_update_authentication"
        }
        "native receive ended (session_protocol, UpdateStreamEnded)" => {
            "session_protocol_update_stream_ended"
        }
        "native receive ended (session_protocol, UnknownUpdateConversation)" => {
            "stale_conversation_inventory"
        }
        "native receive ended (session_protocol, ConversationTransport)" => {
            "session_protocol_conversation_transport"
        }
        "native receive ended (session_protocol, ConversationEncoding)" => {
            "session_protocol_conversation_encoding"
        }
        "native receive ended (session_protocol, ConversationCount)" => {
            "session_protocol_conversation_count"
        }
        "native receive ended (session_protocol, EmptyConversation)" => {
            "session_protocol_empty_conversation"
        }
        "native receive ended (session_protocol, OversizedConversation)" => {
            "session_protocol_oversized_conversation"
        }
        "native receive ended (session_protocol, ConversationCursor)" => {
            "session_protocol_conversation_cursor"
        }
        "native receive ended (session_protocol, PaginationLimit)" => {
            "session_protocol_pagination_limit"
        }
        "native receive ended (session_protocol, HistoryModel)" => "session_protocol_history_model",
        "native receive ended (session_protocol, UnsupportedHistoryContent)" => {
            "unsupported_history_content"
        }
        "native receive ended (session_protocol, ConversationModel)" => {
            "session_protocol_conversation_model"
        }
        "native receive ended (session_protocol, ParticipantIdentity)" => {
            "session_protocol_participant_identity"
        }
        "native receive ended (session_protocol, ParticipantAddressConflict)" => {
            "session_protocol_participant_address_conflict"
        }
        "native receive ended (session_protocol, InvalidUnreadCount)" => {
            "session_protocol_invalid_unread_count"
        }
        "native receive ended (session_protocol, ConversationText)" => {
            "session_protocol_conversation_text"
        }
        "native receive ended (session_protocol, ConversationIdentifier)" => {
            "session_protocol_conversation_identifier"
        }
        "native receive ended (session_protocol, TooManyParticipants)" => {
            "session_protocol_too_many_participants"
        }
        "native receive ended (session_protocol, MissingParticipants)" => {
            "session_protocol_missing_participants"
        }
        "native receive ended (session_protocol, DuplicateParticipants)" => {
            "session_protocol_duplicate_participants"
        }
        "native receive ended (session_protocol, DuplicateConversations)" => {
            "session_protocol_duplicate_conversations"
        }
        "native receive ended (session_protocol, ParticipantRoleConflict)" => {
            "session_protocol_participant_role_conflict"
        }
        "native receive ended (session_protocol, ParticipantNameConflict)" => {
            "session_protocol_participant_name_conflict"
        }
        "native receive ended (session_protocol, DirectParticipants)" => {
            "session_protocol_direct_participants"
        }
        "native receive ended (receive_protocol, SessionPreempted)" => "session_preempted",
        _ => "unclassified",
    }
}

/// Validate helper-reported staged paths before they enter daemon
/// state. Unverifiable paths are dropped; attachment metadata stays so the
/// client still sees that an attachment exists.
fn scrub_staged_paths(mut wire: WireMessage) -> WireMessage {
    let roots = [default_staging_directory(), adapter_staging_directory()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let import_directory = imported_staging_directory().ok();
    for attachment in &mut wire.attachments {
        if let Some(path) = attachment.staged_path.take() {
            let imported = import_directory
                .as_deref()
                .and_then(|directory| import_staged_path(&path, &roots, directory).ok());
            match imported {
                Some(valid) => attachment.staged_path = valid.to_str().map(str::to_string),
                None => warn!("dropping unverifiable staged attachment path"),
            }
        }
    }
    wire
}

/// Merge normalized messages without reconciling removals: upsert
/// each record as added or updated. Used for live events and for
/// generation chunks whose removals wait for the closing chunk.
fn merge_messages(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    conversation_id: &ConversationId,
    messages: Vec<handover_core::Message>,
) {
    for message in messages {
        let known = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .message(&message.id)
            .is_some();
        let change = if known {
            MessageEvent::Updated(message)
        } else {
            MessageEvent::Added(message)
        };
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Message(change)),
        );
    }
    state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging_mut()
        .sort_window(conversation_id);
}

/// Remove stored conversations for one account that are absent from a
/// complete keep-set (one full list or one closed generation).
async fn reconcile_against(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    account_id: &MessagingAccountId,
    keep: &HashSet<String>,
) {
    let stale: Vec<ConversationId> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_conversations()
        .into_iter()
        .map(|conversation| conversation.id)
        .filter(|id| &id.account_id == account_id && !keep.contains(&id.local_id))
        .collect();
    let archive = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .message_archive
        .clone();
    for id in stale {
        if let Some(archive) = &archive
            && archive
                .remove(id.account_id.as_str().to_owned(), Some(id.local_id.clone()))
                .await
                .is_err()
        {
            warn!("could not remove archived messaging data");
        }
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Conversation(ConversationEvent::Removed(id))),
        );
    }
}

/// Publish an already-applied reconcile outcome: translate each stored
/// change back into its event form so subscribers observe the same
/// authoritative window the daemon now holds.
async fn publish_outcome(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    outcome: crate::messaging::MessagingOutcome,
) {
    use crate::messaging::MessagingChange;
    let archive = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .message_archive
        .clone();
    for change in outcome.changes {
        crate::log_messaging_change(change.clone());
        let event = match &change {
            MessagingChange::MessageAdded(id) | MessagingChange::MessageUpdated(id) => {
                let guard = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match guard.messaging().message(id) {
                    Some(message) => {
                        let event = if matches!(change, MessagingChange::MessageAdded(_)) {
                            MessageEvent::Added(message.clone())
                        } else {
                            MessageEvent::Updated(message.clone())
                        };
                        Some(StateEvent::Messaging(MessagingEvent::Message(event)))
                    }
                    None => None,
                }
            }
            MessagingChange::MessageRemoved(id) => {
                if let Some(archive) = &archive
                    && archive.remove_message(id.clone()).await.is_err()
                {
                    warn!("could not remove archived messaging data");
                }
                Some(StateEvent::Messaging(MessagingEvent::Message(
                    MessageEvent::Removed(id.clone()),
                )))
            }
            _ => None,
        };
        if let Some(event) = event {
            publish_event(events, event);
        }
    }
}

fn clear_account_typing(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    account: &MessagingAccountId,
) {
    let typing = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_typing();
    for typing in typing
        .into_iter()
        .filter(|typing| &typing.conversation_id.account_id == account)
    {
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Typing(TypingState {
                conversation_id: typing.conversation_id,
                participant_ids: Vec::new(),
            })),
        );
    }
}

pub(super) fn mark_helper_accounts_down(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
) {
    let accounts: Vec<handover_core::MessagingAccount> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_accounts();
    for mut account in accounts {
        clear_account_typing(state, events, &account.id);
        if !account.connected {
            continue;
        }
        account.connected = false;
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Account(MessagingAccountEvent::Updated(
                account,
            ))),
        );
    }
    info!("messaging helper disconnected; accounts marked offline");
}
