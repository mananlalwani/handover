//! Persistent provider history pages, separate from the bounded live window.
mod search;
use handover_core::{ConversationId, Message, MessageId};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
type Page = (Vec<Message>, Option<String>);

pub(crate) struct MessageArchive {
    db: Mutex<Connection>,
    timeline_index: std::sync::Once,
    media_index: std::sync::Once,
}
impl MessageArchive {
    pub(crate) fn open_default() -> Result<Arc<Self>, Error> {
        let directory = crate::storage::directory().ok_or("state directory unavailable")?;
        Self::open(&directory.join("messaging-history.sqlite"))
    }
    pub(crate) fn open(path: &Path) -> Result<Arc<Self>, Error> {
        let parent = path.parent().ok_or("archive parent unavailable")?;
        let db = crate::storage::open_private_database(path, parent)?;
        let _ = db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
        db.execute_batch("
            CREATE TABLE IF NOT EXISTS archive_settings(id INTEGER PRIMARY KEY CHECK(id=1), limit_mib INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS messages(account TEXT, thread TEXT, id TEXT, payload TEXT NOT NULL, PRIMARY KEY(account,thread,id));
            CREATE TABLE IF NOT EXISTS pages(account TEXT, thread TEXT, before_id TEXT, ids TEXT NOT NULL, next_id TEXT, PRIMARY KEY(account,thread,before_id));")?;
        let limit: u32 = db
            .query_row(
                "SELECT limit_mib FROM archive_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(1024);
        apply_limit(&db, limit)?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            timeline_index: std::sync::Once::new(),
            media_index: std::sync::Once::new(),
        }))
    }
    pub(crate) async fn settings(
        self: &Arc<Self>,
        limit: Option<u32>,
    ) -> Result<(u32, u64), Error> {
        self.run(move |db| {
            if let Some(limit) = limit {
                let old: i64 = db.pragma_query_value(None, "max_page_count", |row| row.get(0))?;
                apply_limit(db, limit)?;
                if let Err(error) = db.execute("INSERT INTO archive_settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET limit_mib=excluded.limit_mib", [limit]) {
                    db.pragma_update(None, "max_page_count", old)?;
                    return Err(error.into());
                }
            }
            let pages: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
            let size: i64 = db.pragma_query_value(None, "page_size", |row| row.get(0))?;
            let max: i64 = db.pragma_query_value(None, "max_page_count", |row| row.get(0))?;
            Ok(((max * size / (1024 * 1024)) as u32, (pages * size) as u64))
        }).await
    }
    async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let archive = self.clone();
        tokio::task::spawn_blocking(move || {
            work(&mut *archive.db.lock().map_err(|_| "archive lock poisoned")?)
        })
        .await?
    }
    pub(crate) async fn merge(self: &Arc<Self>, messages: Vec<Message>) -> Result<(), Error> {
        self.run(move |db| {
            let tx = db.transaction()?;
            upsert(&tx, &messages)?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
    pub(crate) async fn store_page(
        self: &Arc<Self>,
        id: ConversationId,
        before: Option<String>,
        mut messages: Vec<Message>,
        next: Option<String>,
    ) -> Result<(), Error> {
        self.run(move |db| {
            messages.sort_by(|a,b| (a.sent_at,&a.id.local_id).cmp(&(b.sent_at,&b.id.local_id)));
            let ids: Vec<_> = messages.iter().map(|message| &message.id.local_id).collect();
            let tx = db.transaction()?;
            upsert(&tx, &messages)?;
            tx.execute("INSERT INTO pages VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account,thread,before_id) DO UPDATE SET ids=excluded.ids,next_id=excluded.next_id WHERE pages.ids IS NOT excluded.ids OR pages.next_id IS NOT excluded.next_id",
                params![id.account_id.as_str(),id.local_id,before.unwrap_or_default(),serde_json::to_string(&ids)?,next])?;
            tx.commit()?; Ok(())
        }).await
    }
    pub(crate) async fn history(
        self: &Arc<Self>,
        id: ConversationId,
        limit: usize,
        before: Option<String>,
        latest: Option<Message>,
    ) -> Result<Option<Page>, Error> {
        self.run(move |db| {
            let cursor = before.as_deref().unwrap_or_default();
            let mut row: Option<(String,Option<String>)> = db.query_row(
                "SELECT ids,next_id FROM pages WHERE account=?1 AND thread=?2 AND before_id=?3",
                params![id.account_id.as_str(),id.local_id,cursor],|row| Ok((row.get(0)?,row.get(1)?))).optional()?;
            let exact = row.is_some();
            if row.is_none() && before.is_some() {
                row = db.query_row("SELECT ids,next_id FROM pages WHERE account=?1 AND thread=?2 AND EXISTS(SELECT 1 FROM json_each(pages.ids) WHERE value=?3) ORDER BY rowid DESC LIMIT 1",
                    params![id.account_id.as_str(),id.local_id,cursor],|row| Ok((row.get(0)?,row.get(1)?))).optional()?;
            }
            let Some((encoded,next)) = row else { return Ok(None); };
            let ids: Vec<String> = serde_json::from_str(&encoded)?;
            let mut lookup = db.prepare_cached("SELECT payload FROM messages WHERE account=?1 AND thread=?2 AND id=?3")?;
            if before.is_none() && let (Some(latest), Some(head)) = (&latest, ids.last()) {
                let payload: Option<String> = lookup.query_row(
                    params![id.account_id.as_str(),id.local_id,head],|row| row.get(0)).optional()?;
                let Some(payload) = payload else { return Ok(None); };
                let saved: Message = serde_json::from_str(&payload)?;
                if (latest.sent_at, &latest.id.local_id) > (saved.sent_at, &saved.id.local_id) { return Ok(None); }
            }
            let end = if exact { ids.len() } else { ids.iter().position(|id| id == cursor).ok_or("archive cursor missing")? };
            if !exact && end == 0 { return Ok(None); }
            let start = end.saturating_sub(limit.clamp(1,100));
            let next = if start > 0 { Some(ids[start].clone()) } else { next };
            let mut messages = Vec::with_capacity(end-start);
            for local_id in &ids[start..end] {
                let payload: Option<String> = lookup.query_row(
                    params![id.account_id.as_str(),id.local_id,local_id],|row| row.get(0)).optional()?;
                let Some(payload) = payload else { return Ok(None); };
                let message: Message = serde_json::from_str(&payload)?;
                handover_core::validate_message(&message)?;
                if message.id.conversation_id != id || &message.id.local_id != local_id {
                    return Err("archive message identity mismatch".into());
                }
                messages.push(message);
            }
            Ok(Some((messages,next)))
        }).await
    }
    /// Boundary of a provider page containing this exact archived message.
    pub(crate) async fn page_cursor(
        self: &Arc<Self>,
        id: MessageId,
    ) -> Result<Option<Option<String>>, Error> {
        self.run(move |db| {
            let before: Option<String> = db.query_row(
                "SELECT before_id FROM pages WHERE account=?1 AND thread=?2 AND EXISTS(SELECT 1 FROM json_each(pages.ids) WHERE value=?3) ORDER BY rowid DESC LIMIT 1",
                params![id.conversation_id.account_id.as_str(), id.conversation_id.local_id, id.local_id], |row| row.get(0)).optional()?;
            Ok(before.map(|before| (!before.is_empty()).then_some(before)))
        }).await
    }
    pub(crate) async fn remove_message(self: &Arc<Self>, id: MessageId) -> Result<(), Error> {
        self.run(move |db| {
            db.execute(
                "DELETE FROM messages WHERE account=?1 AND thread=?2 AND id=?3",
                params![
                    id.conversation_id.account_id.as_str(),
                    id.conversation_id.local_id,
                    id.local_id
                ],
            )?;
            Ok(())
        })
        .await
    }
    pub(crate) async fn remove(
        self: &Arc<Self>,
        account: String,
        thread: Option<String>,
    ) -> Result<(), Error> {
        self.run(move |db| {
            let tx = db.transaction()?;
            for table in ["messages", "pages"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE account=?1 AND (?2 IS NULL OR thread=?2)"),
                    params![account, thread],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}
fn apply_limit(db: &Connection, limit: u32) -> Result<(), Error> {
    if !(16..=1_048_576).contains(&limit) {
        return Err("Archive size must be between 16 and 1048576 MiB".into());
    }
    let size: i64 = db.pragma_query_value(None, "page_size", |row| row.get(0))?;
    let used: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let pages = i64::from(limit) * 1024 * 1024 / size;
    if pages < used {
        return Err(
            "Archive size is smaller than the stored history; choose a larger limit".into(),
        );
    }
    db.pragma_update(None, "max_page_count", pages)?;
    Ok(())
}
fn upsert(db: &Connection, messages: &[Message]) -> Result<(), Error> {
    // An identical replay must not fire the full-text index update trigger.
    let mut statement = db.prepare_cached(
        "INSERT INTO messages VALUES(?1,?2,?3,?4)
         ON CONFLICT(account,thread,id) DO UPDATE SET payload=excluded.payload
         WHERE messages.payload IS NOT excluded.payload",
    )?;
    let mut payload = Vec::new();
    for message in messages {
        payload.clear();
        serde_json::to_writer(&mut payload, message)?;
        statement.execute(params![
            message.id.conversation_id.account_id.as_str(),
            message.id.conversation_id.local_id,
            message.id.local_id,
            std::str::from_utf8(&payload)?
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::{MessagingAccountId, Participant};
    use std::os::unix::fs::PermissionsExt;
    fn id() -> ConversationId {
        ConversationId::new(MessagingAccountId::new("fixture"), "thread")
    }
    fn message(number: u32) -> Message {
        Message {
            id: MessageId::new(id(), format!("m{number:04}")),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: None,
            sent_at: Some(i64::from(number)),
            text: Some("fixture".into()),
            attachments: Vec::new(),
            reply_preview: None,
            reply_to: None,
            reactions: Vec::new(),
            deleted: false,
        }
    }
    #[tokio::test]
    async fn replaying_an_identical_page_does_not_update_rows_or_search_index() {
        let directory = tempfile::tempdir().unwrap();
        let archive = MessageArchive::open(&directory.path().join("history.sqlite")).unwrap();
        archive
            .store_page(id(), None, vec![message(1)], None)
            .await
            .unwrap();
        archive.search("fixture".into(), None, 0).await.unwrap();
        let before = archive.db.lock().unwrap().total_changes();
        archive
            .store_page(id(), None, vec![message(1)], None)
            .await
            .unwrap();
        assert_eq!(archive.db.lock().unwrap().total_changes(), before);
        let mut edited = message(1);
        edited.text = Some("replacement".into());
        archive.merge(vec![edited]).await.unwrap();
        assert_eq!(
            archive
                .search("replacement".into(), None, 0)
                .await
                .unwrap()
                .0
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn refresh_cursor_selects_the_scoped_page_containing_the_source_message() {
        let directory = tempfile::tempdir().unwrap();
        let archive = MessageArchive::open(&directory.path().join("history.sqlite")).unwrap();
        archive
            .store_page(id(), None, vec![message(3)], Some("m0003".into()))
            .await
            .unwrap();
        archive
            .store_page(
                id(),
                Some("m0003".into()),
                vec![message(1), message(2)],
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            archive.page_cursor(message(1).id).await.unwrap(),
            Some(Some("m0003".into()))
        );
        assert_eq!(
            archive.page_cursor(message(3).id).await.unwrap(),
            Some(None)
        );
        let mut foreign = message(1).id;
        foreign.conversation_id.account_id = MessagingAccountId::new("other");
        assert_eq!(archive.page_cursor(foreign).await.unwrap(), None);
    }
    #[tokio::test]
    async fn history_beyond_the_live_window_survives_restart_and_supports_smaller_pages() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let archive = MessageArchive::open(&path).unwrap();
        for top in [500, 400, 300, 200, 100] {
            let before = (top < 500).then(|| format!("m{:04}", top + 1));
            let next = (top > 100).then(|| format!("m{:04}", top - 99));
            archive
                .store_page(
                    id(),
                    before,
                    ((top - 99)..=top).map(message).collect(),
                    next,
                )
                .await
                .unwrap();
        }
        drop(archive);
        let archive = MessageArchive::open(&path).unwrap();
        let mut cursor = None;
        let mut ids = std::collections::BTreeSet::new();
        loop {
            let (messages, next) = archive
                .history(id(), 20, cursor, None)
                .await
                .unwrap()
                .unwrap();
            for message in messages {
                assert!(ids.insert(message.id.local_id));
            }
            if next.is_none() {
                break;
            }
            cursor = next;
        }
        assert_eq!(ids.len(), 500);
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    #[tokio::test]
    async fn live_updates_and_explicit_removals_do_not_serve_stale_archived_pages() {
        let directory = tempfile::tempdir().unwrap();
        let archive = MessageArchive::open(&directory.path().join("history.sqlite")).unwrap();
        archive
            .store_page(id(), None, vec![message(1)], None)
            .await
            .unwrap();
        assert!(
            archive
                .history(id(), 20, None, Some(message(2)))
                .await
                .unwrap()
                .is_none()
        );
        let mut updated = message(1);
        updated.text = Some("updated".into());
        archive.merge(vec![updated.clone()]).await.unwrap();
        assert_eq!(
            archive
                .history(id(), 20, None, None)
                .await
                .unwrap()
                .unwrap()
                .0,
            vec![updated]
        );
        archive.remove_message(message(1).id).await.unwrap();
        assert!(
            archive
                .history(id(), 20, None, None)
                .await
                .unwrap()
                .is_none()
        );
        archive
            .store_page(id(), None, vec![message(2)], None)
            .await
            .unwrap();
        archive.remove("fixture".into(), None).await.unwrap();
        assert!(
            archive
                .history(id(), 20, None, None)
                .await
                .unwrap()
                .is_none()
        );
    }
    #[tokio::test]
    async fn limit_is_persisted_and_invalid_or_destructive_changes_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let archive = MessageArchive::open(&path).unwrap();
        assert_eq!(archive.settings(None).await.unwrap().0, 1024);
        assert_eq!(archive.settings(Some(32)).await.unwrap().0, 32);
        assert!(archive.settings(Some(0)).await.is_err());
        assert!(archive.settings(Some(u32::MAX)).await.is_err());
        drop(archive);
        let archive = MessageArchive::open(&path).unwrap();
        assert_eq!(archive.settings(None).await.unwrap().0, 32);
        archive
            .run(|db| {
                db.execute("CREATE TABLE bulk(payload BLOB)", [])?;
                db.execute("INSERT INTO bulk VALUES(zeroblob(18000000))", [])?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(archive.settings(Some(16)).await.is_err());
        assert_eq!(archive.settings(None).await.unwrap().0, 32);
    }

    #[tokio::test]
    async fn storage_exhaustion_preserves_the_last_complete_page_across_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let archive = MessageArchive::open(&path).unwrap();
        archive.settings(Some(16)).await.unwrap();
        let mut saved = vec![message(0)];
        archive
            .store_page(id(), None, saved.clone(), None)
            .await
            .unwrap();
        let mut filled = false;
        for batch in 0..8 {
            let mut replacement = message(0);
            replacement.text = Some(format!("replacement {batch}"));
            let mut page = vec![replacement];
            for number in (batch * 99 + 1)..=(batch * 99 + 99) {
                let mut item = message(number);
                item.text = Some("📱".repeat(handover_core::messaging::MAX_TEXT_CHARS));
                handover_core::validate_message(&item).unwrap();
                page.push(item);
            }
            if archive
                .store_page(id(), None, page.clone(), None)
                .await
                .is_err()
            {
                filled = true;
                break;
            }
            saved = page;
        }
        assert!(filled, "bounded archive must reject writes once full");
        assert_eq!(
            archive
                .history(id(), 100, None, None)
                .await
                .unwrap()
                .unwrap()
                .0,
            saved
        );
        assert!(std::fs::metadata(&path).unwrap().len() <= 16 * 1024 * 1024);
        drop(archive);
        let archive = MessageArchive::open(&path).unwrap();
        assert_eq!(archive.settings(None).await.unwrap().0, 16);
        assert_eq!(
            archive
                .history(id(), 100, None, None)
                .await
                .unwrap()
                .unwrap()
                .0,
            saved
        );
    }
    #[test]
    fn refuses_symlink_archive() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let target = directory.path().join("target");
        std::fs::write(&target, b"preserved").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(MessageArchive::open(&path).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"preserved");
    }
}
