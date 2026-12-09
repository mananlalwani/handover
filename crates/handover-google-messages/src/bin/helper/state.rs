use super::*;

pub(super) fn login_failure_prompt(error: &handover_google_messages::ProbeError) -> String {
    let mut diagnostic = error.code().to_owned();
    if let Some(status) = error.http_status() {
        diagnostic.push_str(&format!(", HTTP {status}"));
    }
    if let Some(status) = error.rpc_status() {
        diagnostic.push_str(&format!(", RPC {status:?}"));
    }
    if let Some(reason) = error.rpc_reason() {
        diagnostic.push_str(&format!(", reason {reason:?}"));
    }
    if let handover_google_messages::ProbeError::ReceiveProtocol(cause) = error {
        diagnostic.push_str(&format!(", framing {cause:?}"));
    }
    if let handover_google_messages::ProbeError::CredentialStore(cause) = error {
        return format!(
            "Native account verified, but Google authentication was not saved ({cause:?}). Sign in again; do not pair again."
        );
    }
    format!("Native login failed ({diagnostic}). Check phone pairing state before retrying.")
}

#[derive(serde::Deserialize)]
pub(super) struct Control {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) account: Option<String>,
    pub(super) request_id: Option<String>,
}

/// One read is capped just past the contract's line limit, plus room for the
/// newline and a byte of overshoot that proves the line was too long.
pub(super) const MAX_LINE_READ: u64 = (MAX_HELPER_LINE_BYTES + 2) as u64;

pub(super) fn encode(event: &HelperEvent) -> String {
    serde_json::to_string(event).unwrap_or_else(|_| {
        // Unreachable for the fixed event set, but never emit an empty line:
        // the daemon reads newline-delimited JSON and treats a blank line as
        // end of input for that read.
        r#"{"type":"error","message":"event encoding failed"}"#.to_string()
    })
}

/// Build the announcement for one account this helper knows about.
///
/// Saved registration alone does not establish a live receive session.
pub(super) fn announcement(account: &str) -> HelperEvent {
    HelperEvent::Account {
        account: account.to_string(),
        label: ACCOUNT_LABEL.into(),
        connected: false,
        authenticated: false,
    }
}

pub(super) fn disconnected(account: &str) -> HelperEvent {
    HelperEvent::Account {
        account: account.to_owned(),
        label: "Google Messages (offline)".into(),
        connected: false,
        authenticated: false,
    }
}

pub(super) struct NativeHelper {
    /// `None` when no absolute state directory is configured. The helper
    /// still answers `Hello` in that case; it simply has nothing to restore.
    pub(super) store: Option<SessionStore>,
    /// Accounts this helper has announced, so `Logout` removes exactly what
    /// `Login` and `Hello` created.
    pub(super) accounts: BTreeSet<String>,
    pub(super) online: BTreeSet<String>,
    pub(super) shutdown: bool,
    pub(super) pending_login: Option<(String, LoginBootstrap)>,
    pub(super) pending_sync: Option<String>,
    pub(super) pending_history: Option<HistoryRequest>,
    pub(super) inflight_history: Option<HistoryRequest>,
    pub(super) conversation_generation: u64,
    pub(super) cursor_links: VecDeque<CursorLink>,
    pub(super) cursor_links_loaded: bool,
    pub(super) conversations: BTreeMap<(String, String), handover_core::messaging::Conversation>,
    pub(super) login_active: Option<String>,
    pub(super) confirmed: BTreeMap<String, ConfirmedPairing>,
    pub(super) desktop_credentials: bool,
}

impl NativeHelper {
    pub(super) fn new() -> Self {
        Self {
            store: SessionStore::default_store().ok(),
            accounts: BTreeSet::new(),
            online: BTreeSet::new(),
            shutdown: false,
            pending_login: None,
            pending_sync: None,
            pending_history: None,
            inflight_history: None,
            conversation_generation: 0,
            cursor_links: VecDeque::new(),
            cursor_links_loaded: false,
            conversations: BTreeMap::new(),
            login_active: None,
            confirmed: BTreeMap::new(),
            desktop_credentials: true,
        }
    }

    pub(super) fn shutdown_requested(&self) -> bool {
        self.shutdown
    }

    pub(super) fn handle_line(&mut self, line: &[u8]) -> Vec<String> {
        // Bound before parsing so an oversized line costs nothing beyond the
        // read. The message names no content.
        if line.len() > MAX_HELPER_LINE_BYTES {
            return vec![encode(&HelperEvent::Error {
                message: "helper line too large".into(),
                fetch_id: None,
            })];
        }
        let command: HelperCommand = match serde_json::from_slice(line) {
            Ok(command) => command,
            Err(_) => {
                return vec![encode(&HelperEvent::Error {
                    message: "malformed command".into(),
                    fetch_id: None,
                })];
            }
        };
        // Bundle size is enforced before decode cost grows.
        if let HelperCommand::Login { bundle_b64, .. } = &command
            && bundle_b64.len() > MAX_BUNDLE_BYTES
        {
            return vec![encode(&HelperEvent::Error {
                message: "credential bundle too large".into(),
                fetch_id: None,
            })];
        }
        self.dispatch(command).iter().map(encode).collect()
    }

    pub(super) fn dispatch(&mut self, command: HelperCommand) -> Vec<HelperEvent> {
        match command {
            HelperCommand::Hello => self.hello(),
            HelperCommand::Login {
                account,
                bundle_b64,
            } => self.login(&account, &Zeroizing::new(bundle_b64)),
            HelperCommand::Logout { account } => self.logout(&account),
            HelperCommand::Shutdown => {
                self.shutdown = true;
                Vec::new()
            }
            // One pending read coalesces repeated requests while network work
            // is active. A completed inventory is published as one generation.
            HelperCommand::ListConversations { account } | HelperCommand::Sync { account } => {
                if self.desktop_credentials && self.confirmed.contains_key(&account) {
                    self.pending_sync = Some(account);
                }
                Vec::new()
            }
            HelperCommand::FetchMessage { fetch_id, .. } => vec![HelperEvent::Error {
                message: "native original-message lookup unavailable".into(),
                fetch_id: Some(fetch_id),
            }],
            HelperCommand::MarkRead { .. } | HelperCommand::Typing { .. } => Vec::new(),
            // Keep one pending history request. Unsupported or excess work
            // fails explicitly instead of leaving a daemon waiter open.
            HelperCommand::FetchHistory {
                account,
                conversation,
                limit,
                cursor,
                fetch_id,
            } => {
                if self.desktop_credentials
                    && self.confirmed.contains_key(&account)
                    && self.pending_history.is_none()
                    && (1..=200).contains(&limit)
                    && cursor.as_ref().is_none_or(|value| value.len() <= 2048)
                {
                    let cursor = match cursor {
                        Some(public) => match self.cursor_links.iter().rev().find(|link| {
                            link.account == account
                                && link.conversation == conversation
                                && link.message == public
                        }) {
                            Some(link) => Some(link.native.clone()),
                            None => {
                                return vec![HelperEvent::Error {
                                    message: "native history cursor is no longer available".into(),
                                    fetch_id,
                                }];
                            }
                        },
                        None => None,
                    };
                    self.pending_history = Some(HistoryRequest {
                        account,
                        conversation,
                        limit: limit.min(50),
                        cursor,
                        fetch_id,
                    });
                    Vec::new()
                } else {
                    vec![HelperEvent::Error {
                        message: UNAVAILABLE.into(),
                        fetch_id,
                    }]
                }
            }
            HelperCommand::SendText { request_id, .. }
            | HelperCommand::SendMedia { request_id, .. }
            | HelperCommand::SendMediaBatch { request_id, .. }
            | HelperCommand::React { request_id, .. }
            | HelperCommand::DeleteMessage { request_id, .. }
            | HelperCommand::OpenConversation { request_id, .. } => {
                vec![HelperEvent::CommandResult {
                    request_id,
                    // Rejection, not acceptance: nothing was submitted, so no
                    // outgoing operation may be recorded as sent.
                    ok: false,
                    error: Some(UNAVAILABLE.into()),
                }]
            }
        }
    }

    pub(super) fn hello(&mut self) -> Vec<HelperEvent> {
        let mut events = vec![HelperEvent::Hello {
            helper_protocol: HELPER_PROTOCOL,
            name: HELPER_NAME.into(),
        }];
        let Some(store) = &self.store else {
            events.push(HelperEvent::Error {
                message: "native session store unavailable".into(),
                fetch_id: None,
            });
            return events;
        };
        // A saved pending registration is announced so a restarted daemon shows
        // the account without asking the user to register again. It is not
        // authenticated: no phone is paired and nothing has been re-attested
        // with Google. The persisted random alias is valid
        // for the daemon account gate and discloses no provider identity.
        match ConfirmedPairing::restore_all(store) {
            Ok(confirmed) => {
                for pairing in confirmed {
                    let account = pairing.account_id().to_owned();
                    self.accounts.insert(account.clone());
                    self.confirmed.insert(account.clone(), pairing);
                    let online = self.online.contains(&account);
                    events.push(HelperEvent::Account {
                        account,
                        label: if online {
                            "Google Messages"
                        } else {
                            "Google Messages (offline)"
                        }
                        .into(),
                        connected: online,
                        authenticated: online,
                    });
                }
            }
            Err(_) => {
                events.push(HelperEvent::Error {
                    message: "native confirmed session store is unreadable".into(),
                    fetch_id: None,
                });
                return events;
            }
        }
        match UnpairedRegistration::restore_all_pending_with_keys(store) {
            Ok(pending) => {
                for (_key, registration) in pending {
                    let account = registration.handover_account_id().to_owned();
                    if !self.confirmed.contains_key(&account) {
                        self.accounts.insert(account.clone());
                        events.push(announcement(&account));
                    }
                }
            }
            // Fail closed: a record this build cannot validate must not be
            // announced as a usable account.
            Err(_) => events.push(HelperEvent::Error {
                message: "native session store is unreadable".into(),
                fetch_id: None,
            }),
        }
        if self.restore_cursor_links().is_err() {
            events.push(HelperEvent::Error {
                message: "native history cursor cache unavailable".into(),
                fetch_id: None,
            });
        }
        events
    }

    pub(super) fn login(&mut self, account: &str, bundle_b64: &str) -> Vec<HelperEvent> {
        if check_account_id(account).is_err() {
            return vec![HelperEvent::Error {
                message: "login rejected: invalid account name".into(),
                fetch_id: None,
            }];
        }
        if self.login_active.is_some() {
            return vec![HelperEvent::Error {
                message: "native operation already active for an account".into(),
                fetch_id: None,
            }];
        }
        let Some(store) = &self.store else {
            return vec![HelperEvent::Error {
                message: "native session store unavailable".into(),
                fetch_id: None,
            }];
        };
        let bootstrap = match LoginBootstrap::from_bundle(account, bundle_b64, store) {
            Ok(bootstrap) => bootstrap,
            Err(error) => {
                return vec![HelperEvent::Error {
                    message: format!("native login rejected ({})", error.code()),
                    fetch_id: None,
                }];
            }
        };
        self.login_active = Some(account.to_owned());
        self.pending_login = Some((account.to_owned(), bootstrap));
        self.accounts.insert(account.to_owned());
        vec![announcement(account)]
    }

    pub(super) fn save_cursor_links(&self) -> Result<(), ()> {
        let store = self
            .store
            .as_ref()
            .ok_or(())?
            .history_cursor_store()
            .map_err(|_| ())?;
        // Serialize borrowed entries so the in-memory index stays redacted and
        // each dropped disk buffer is erased.
        #[derive(serde::Serialize)]
        struct Borrowed<'a> {
            version: u32,
            links: &'a VecDeque<CursorLink>,
        }
        let bytes = Zeroizing::new(
            serde_json::to_vec(&Borrowed {
                version: 1,
                links: &self.cursor_links,
            })
            .map_err(|_| ())?,
        );
        if bytes.len() > MAX_CURSOR_BYTES {
            return Err(());
        }
        let record = handover_google_messages::session_store::SessionRecord::new(bytes.to_vec())
            .map_err(|_| ())?;
        store.store("index", &record).map_err(|_| ())
    }

    pub(super) fn restore_cursor_links(&mut self) -> Result<(), ()> {
        if self.cursor_links_loaded {
            return Ok(());
        }
        self.cursor_links_loaded = true;
        let store = self
            .store
            .as_ref()
            .ok_or(())?
            .history_cursor_store()
            .map_err(|_| ())?;
        let Some(record) = store.load("index").map_err(|_| ())? else {
            return Ok(());
        };
        if record.as_bytes().len() > MAX_CURSOR_BYTES {
            return Err(());
        }
        let mut saved: SavedCursorLinks =
            serde_json::from_slice(record.as_bytes()).map_err(|_| ())?;
        if saved.version != 1 || saved.links.len() > MAX_CURSOR_LINKS {
            return Err(());
        }
        for link in &saved.links {
            if handover_core::messaging::check_account_id(&link.account).is_err()
                || [&link.conversation, &link.message].iter().any(|value| {
                    value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control)
                })
                || link.native.is_empty()
                || link.native.len() > 2048
            {
                return Err(());
            }
        }
        saved
            .links
            .retain(|link| self.confirmed.contains_key(&link.account));
        self.cursor_links = saved.links;
        Ok(())
    }

    pub(super) fn remember_cursor(
        &mut self,
        account: &str,
        conversation: &str,
        page: &handover_google_messages::history::HistoryPage,
    ) {
        if let (Some(native), Some(floor)) = (
            page.cursor_next.as_ref(),
            page.messages.iter().min_by(|first, second| {
                (first.sent_at, &first.id.local_id).cmp(&(second.sent_at, &second.id.local_id))
            }),
        ) {
            self.cursor_links.retain(|link| {
                !(link.account == account
                    && link.conversation == conversation
                    && link.message == floor.id.local_id)
            });
            if self.cursor_links.len() == MAX_CURSOR_LINKS {
                self.cursor_links.pop_front();
            }
            self.cursor_links.push_back(CursorLink {
                account: account.into(),
                conversation: conversation.into(),
                message: floor.id.local_id.clone(),
                native: native.clone(),
            });
        }
    }

    pub(super) fn take_history_for(&mut self, account: &str) -> Vec<HistoryRequest> {
        let mut dropped = Vec::new();
        if self
            .pending_history
            .as_ref()
            .is_some_and(|request| request.account == account)
        {
            dropped.extend(self.pending_history.take());
        }
        if self
            .inflight_history
            .as_ref()
            .is_some_and(|request| request.account == account)
        {
            dropped.extend(self.inflight_history.take());
        }
        dropped
    }

    pub(super) fn next_conversation_generation(&mut self) -> u64 {
        self.conversation_generation = self.conversation_generation.wrapping_add(1).max(1);
        self.conversation_generation
    }

    pub(super) fn end_live_session(&mut self, account: &str) -> Vec<HistoryRequest> {
        self.online.remove(account);
        let dropped = self.take_history_for(account);
        if self.pending_sync.as_deref() == Some(account) {
            self.pending_sync = None;
        }
        dropped
    }

    pub(super) fn logout(&mut self, account: &str) -> Vec<HelperEvent> {
        if !self.accounts.contains(account) {
            return Vec::new();
        }
        let mut events = self
            .take_history_for(account)
            .into_iter()
            .map(|request| HelperEvent::Error {
                message: "native history interrupted".into(),
                fetch_id: request.fetch_id,
            })
            .collect::<Vec<_>>();
        if self.pending_sync.as_deref() == Some(account) {
            self.pending_sync = None;
        }
        self.conversations.retain(|(owner, _), _| owner != account);
        self.cursor_links.retain(|link| link.account != account);
        // Stop this account's transient work before forgetting local credentials.
        // No remote revocation has been implemented.
        if self.login_active.as_deref() == Some(account) {
            self.login_active = None;
            self.pending_login = None;
        }
        if self.save_cursor_links().is_err() {
            events.push(HelperEvent::Error {
                message: "native history cursor cleanup failed".into(),
                fetch_id: None,
            });
            return events;
        }
        let forgotten = (|| {
            let store = self.store.as_ref().ok_or(())?;
            // Include a confirmation that completed before its actor event
            // was observed. Logout must remove the actual saved record.
            for pairing in ConfirmedPairing::restore_all(store).map_err(|_| ())? {
                if pairing.account_id() == account {
                    pairing.forget(store).map_err(|_| ())?;
                }
            }
            for (key, pending) in
                UnpairedRegistration::restore_all_pending_with_keys(store).map_err(|_| ())?
            {
                if pending.handover_account_id() == account {
                    store.delete(&key).map_err(|_| ())?;
                }
            }
            Ok::<_, ()>(())
        })();
        if forgotten.is_err() {
            events.push(HelperEvent::Error {
                message: "native credentials could not be forgotten".into(),
                fetch_id: None,
            });
            return events;
        }
        self.confirmed.remove(account);
        self.accounts.remove(account);
        self.online.remove(account);
        events.push(HelperEvent::AccountRemoved {
            account: account.to_owned(),
        });
        events
    }
}
