use std::sync::{Arc, RwLock};

use handover_core::{
    Conversation, ConversationSettings, MediaCommand, MessagingAccount, NotificationCommand,
    ReadState, StateEvent,
};
use tokio::sync::broadcast;

use crate::state::StateStore;

use super::Error;

#[cfg(test)]
use futures_util::future::BoxFuture;

#[cfg(test)]
type NotificationHook =
    Arc<dyn Fn(NotificationCommand) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;
#[cfg(test)]
type MediaHook = Arc<dyn Fn(MediaCommand) -> BoxFuture<'static, Result<(), Error>> + Send + Sync>;
#[cfg(test)]
type SettingsHook =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<ConversationSettings>, Error>> + Send + Sync>;

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestHooks {
    pub(crate) on_notification: Option<NotificationHook>,
    pub(crate) on_media: Option<MediaHook>,
    pub(crate) settings: Option<SettingsHook>,
}

/// In-process handle to `handoverd` state, live events, and command dispatch.
#[derive(Clone)]
pub(crate) struct DesktopHost {
    state: Arc<RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    messaging: Option<crate::messaging_backend::MessagingHub>,
    #[cfg(test)]
    hooks: Option<Arc<TestHooks>>,
}

impl DesktopHost {
    pub(super) fn latest_page(&self) -> Option<(String, String)> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transfer_activity
            .latest_page()
    }
    pub(super) fn open_page(&self, id: &str) {
        crate::transfer_activity::page_action(&self.state, &self.events, id, true);
    }

    pub(crate) fn new(
        state: Arc<RwLock<StateStore>>,
        events: broadcast::Sender<StateEvent>,
    ) -> Self {
        Self {
            state,
            events,
            messaging: None,
            #[cfg(test)]
            hooks: None,
        }
    }

    pub(crate) fn with_messaging(
        mut self,
        messaging: crate::messaging_backend::MessagingHub,
    ) -> Self {
        self.messaging = Some(messaging);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_hooks(
        state: Arc<RwLock<StateStore>>,
        events: broadcast::Sender<StateEvent>,
        hooks: TestHooks,
    ) -> Self {
        Self {
            state,
            events,
            messaging: None,
            hooks: Some(Arc::new(hooks)),
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<StateEvent> {
        self.events.subscribe()
    }

    pub(super) fn read_state<T>(&self, read: impl FnOnce(&StateStore) -> T) -> T {
        let guard = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        read(&guard)
    }

    pub(super) fn tray_state(&self) -> (Vec<handover_core::Device>, usize) {
        self.read_state(|state| (state.devices(), state.messaging().unread_count()))
    }

    pub(crate) fn messaging_snapshot(
        &self,
    ) -> (Vec<MessagingAccount>, Vec<Conversation>, Vec<ReadState>) {
        let guard = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            guard.messaging().snapshot_accounts(),
            guard.messaging().snapshot_conversations(),
            guard.messaging().snapshot_read(),
        )
    }

    pub(crate) async fn conversation_settings(&self) -> Result<Vec<ConversationSettings>, Error> {
        #[cfg(test)]
        if let Some(settings) = self.hooks.as_ref().and_then(|h| h.settings.as_ref()) {
            return settings().await;
        }
        let workspace = Arc::clone(
            &self
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_workspace,
        );
        workspace
            .conversation_settings()
            .await
            .map_err(|_| Error::from("conversation settings are unavailable"))
    }

    pub(crate) async fn execute_notification(
        &self,
        command: NotificationCommand,
    ) -> Result<(), Error> {
        #[cfg(test)]
        if let Some(hook) = self.hooks.as_ref().and_then(|h| h.on_notification.as_ref()) {
            return hook(command).await;
        }
        if matches!(command, NotificationCommand::Reply { .. }) {
            return Err("inline reply is unsupported".into());
        }
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .validate_command(&command)
            .map_err(|_| Error::from("notification command rejected"))?;
        let peer_id = command
            .notification_id()
            .device_id
            .as_str()
            .strip_prefix("native:")
            .unwrap_or_default();
        crate::native_backend()
            .ok_or_else(|| Error::from("native backend unavailable"))?
            .execute_notification(peer_id, &command)
            .map_err(|_| Error::from("native notification command not accepted"))
    }

    pub(crate) async fn execute_media(&self, command: MediaCommand) -> Result<(), Error> {
        #[cfg(test)]
        if let Some(hook) = self.hooks.as_ref().and_then(|h| h.on_media.as_ref()) {
            return hook(command).await;
        }
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .validate_media_command(&command)
            .map_err(|_| Error::from("media command rejected"))?;
        let peer_id = command
            .id()
            .device_id
            .as_str()
            .strip_prefix("native:")
            .unwrap_or_default();
        crate::native_backend()
            .ok_or_else(|| Error::from("native backend unavailable"))?
            .execute_media(peer_id, &command)
            .map_err(|_| Error::from("native media command not accepted"))
    }

    pub(crate) async fn mark_message_read(
        &self,
        message_id: &handover_core::MessageId,
    ) -> Result<(), Error> {
        let command = handover_core::MessagingCommand::MarkRead {
            conversation_id: message_id.conversation_id.clone(),
            message_id: Some(message_id.clone()),
        };
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .validate_messaging_command(&command)
            .map_err(|_| Error::from("mark-read command rejected"))?;
        let hub = self
            .messaging
            .as_ref()
            .ok_or_else(|| Error::from("messaging backend unavailable"))?;
        hub.fire(
            handover_google_messages::contract::HelperCommand::MarkRead {
                account: message_id.conversation_id.account_id.as_str().to_owned(),
                conversation: message_id.conversation_id.local_id.clone(),
                message: Some(message_id.local_id.clone()),
            },
        )
        .await
        .map_err(|_| Error::from("messaging backend rejected mark-read"))
    }

    pub(crate) async fn send_message_reply(
        &self,
        conversation_id: &handover_core::ConversationId,
        text: String,
    ) -> Result<(), Error> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("inline reply text is empty".into());
        }
        let body = trimmed.to_owned();
        let command = handover_core::MessagingCommand::SendText {
            conversation_id: conversation_id.clone(),
            text: body.clone(),
            reply_to: None,
        };
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .validate_messaging_command(&command)
            .map_err(|_| Error::from("inline reply command rejected"))?;
        let hub = self
            .messaging
            .as_ref()
            .ok_or_else(|| Error::from("messaging backend unavailable"))?
            .clone();
        let account = conversation_id.account_id.as_str().to_owned();
        let conversation = conversation_id.local_id.clone();
        tokio::spawn(async move {
            let _ = hub
                .request(move |request_id| {
                    handover_google_messages::contract::HelperCommand::SendText {
                        request_id,
                        account,
                        conversation,
                        text: body,
                        reply_to: None,
                    }
                })
                .await;
        });
        Ok(())
    }

    pub(crate) fn ring_peer(&self, peer_id: &str) {
        if let Some(native) = crate::native_backend() {
            let _ = native.ring(peer_id);
        }
    }

    pub(crate) fn set_laptop_audio(&self, peer_id: &str, enable: bool) {
        let Some(native) = crate::native_backend() else {
            return;
        };
        let audio_state = Arc::clone(&self.state);
        let audio_events = self.events.clone();
        let callback =
            Arc::new(move |event| crate::apply_backend_event(&audio_state, &audio_events, event));
        let _ = if enable {
            native.start_audio(peer_id, callback)
        } else {
            native.stop_audio(peer_id, callback)
        };
    }
}
