use std::sync::{Arc, RwLock};

use handover_core::{
    Conversation, ConversationSettings, MediaCommand, MessagingAccount, NotificationCommand,
    ReadState, StateEvent,
};
use tokio::sync::broadcast;

use crate::state::{StateSnapshot, StateStore};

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
    #[cfg(test)]
    hooks: Option<Arc<TestHooks>>,
}

impl DesktopHost {
    pub(crate) fn new(
        state: Arc<RwLock<StateStore>>,
        events: broadcast::Sender<StateEvent>,
    ) -> Self {
        Self {
            state,
            events,
            #[cfg(test)]
            hooks: None,
        }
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
            hooks: Some(Arc::new(hooks)),
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<StateEvent> {
        self.events.subscribe()
    }

    pub(crate) fn snapshot(&self) -> StateSnapshot {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot()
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
}
