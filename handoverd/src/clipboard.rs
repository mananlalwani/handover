use std::fs::File;
use std::io;
use std::process::Command;

use handover_core::ClipboardText;
use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};

fn representations(text: &ClipboardText) -> Vec<MimeSource> {
    // The first text representation supplies the UTF-8 and legacy text aliases.
    let mut sources = vec![MimeSource {
        source: Source::Bytes(text.text.as_bytes().into()),
        mime_type: MimeType::Text,
    }];
    for (mime, value) in [
        ("text/html", text.html.as_deref()),
        ("text/uri-list", text.uri.as_deref()),
    ] {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            sources.push(MimeSource {
                source: Source::Bytes(value.as_bytes().into()),
                mime_type: MimeType::Specific(mime.into()),
            });
        }
    }
    sources
}

// A selection owner lives until the compositor replaces it. Bound both the
// overlapping owners and the time the desktop effect worker waits for setup.
fn offer_rich(sources: Vec<MimeSource>) -> bool {
    static OWNERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
    let Ok(permit) = OWNERS.try_acquire() else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    let result = std::thread::Builder::new()
        .name("clipboard-owner".into())
        .spawn(move || {
            let _permit = permit;
            let mut options = Options::new();
            options.foreground(true);
            if let Ok(owner) = options.prepare_copy_multi(sources)
                && tx.send(()).is_ok()
            {
                let _ = owner.serve();
            }
        });
    result.is_ok() && rx.recv_timeout(crate::local_cmd::COMMAND_TIMEOUT).is_ok()
}

pub(crate) fn apply(text: &ClipboardText) {
    let mirror = crate::mirror();
    if text.html.is_some() || text.uri.is_some() {
        if let Some(mirror) = &mirror {
            mirror.note_remote(&text.text, &text.html, &text.uri);
        }
        if offer_rich(representations(text)) {
            return;
        }
    }
    // A compositor without data-control support gets only the plain fallback.
    // Suppress the representation actually published, including on fallback.
    if let Some(mirror) = mirror {
        mirror.note_remote(&text.text, &None, &None);
    }
    let _ = apply_plain(&text.text);
}

/// Match the actual advertised spelling, preferring an explicit UTF-8 encoding.
pub(crate) fn text_type<'a>(offered: &'a [String], base: &str) -> Option<&'a str> {
    let mut plain = None;
    for mime in offered {
        if mime.eq_ignore_ascii_case(base) {
            plain = Some(mime.as_str());
        } else if let Some((kind, params)) = mime.split_once(';')
            && kind.trim().eq_ignore_ascii_case(base)
            && params.trim().eq_ignore_ascii_case("charset=utf-8")
        {
            return Some(mime);
        }
    }
    plain
}

fn uri_entries(list: &str) -> impl Iterator<Item = &str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// A file share has one destination payload. Never pick a file out of a mixed selection.
pub(crate) fn file_uri(list: &str) -> Result<Option<std::path::PathBuf>, ()> {
    let mut entries = uri_entries(list);
    let Some(first) = entries.next() else {
        return Ok(None);
    };
    let is_file = |entry: &str| {
        entry
            .split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
    };
    if !is_file(first) {
        return if entries.any(is_file) {
            Err(())
        } else {
            Ok(None)
        };
    }
    let url = url::Url::parse(first).map_err(|_| ())?;
    if entries.next().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(());
    }
    url.to_file_path().map(Some)
}

/// Android accepts one web URI, while Wayland offers a CRLF-delimited list.
pub(crate) fn web_uri(list: &str) -> Option<String> {
    let mut entries = uri_entries(list);
    let value = entries.next()?;
    if entries.next().is_some()
        || value.len() > 8192
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let parsed = url::Url::parse(value).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| value.to_owned())
}

pub(crate) fn apply_plain(text: &str) -> io::Result<()> {
    write_clipboard(text, "text/plain")
}

fn write_clipboard(value: &str, mime: &str) -> io::Result<()> {
    let status = crate::local_cmd::feed_and_wait(
        Command::new("wl-copy").args(["--type", mime]),
        value.as_bytes().to_vec(),
    )?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("wl-copy failed"))
    }
}

pub(crate) fn apply_file(path: &str, mime: &str) {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return,
    };
    let _ = crate::local_cmd::feed_file(Command::new("wl-copy").args(["--type", mime]), file);
}

/// MIME types currently offered by the Wayland clipboard, or `None` when the
/// clipboard is unreadable.
pub(crate) async fn offered_types() -> Option<Vec<String>> {
    let output = read_bounded(&["--list-types"], 64 * 1024).await?;
    Some(
        String::from_utf8_lossy(&output)
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect(),
    )
}

/// Read at most 32 KiB of text for one offered MIME type.
pub(crate) async fn read_text_mime(mime: &str) -> Option<String> {
    let mime = mime.to_owned();
    let output = read_bounded(&["--no-newline", "--type", &mime], 32 * 1024).await?;
    if output.len() > 32 * 1024 {
        return None;
    }
    String::from_utf8(output).ok()
}

/// Run `wl-paste` asynchronously with bounded output and bounded time.
async fn read_bounded(args: &[&str], limit: usize) -> Option<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut child = tokio::process::Command::new("wl-paste")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let read_result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut buf = Vec::new();
        stdout
            .take((limit + 1) as u64)
            .read_to_end(&mut buf)
            .await?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, buf))
    })
    .await
    .ok()?
    .ok()?;
    let (status, buf) = read_result;
    (status.success() && buf.len() <= limit).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_offer_keeps_plain_html_and_link_distinct() {
        let clip = ClipboardText {
            device_id: handover_core::DeviceId::new("phone"),
            text: "Example".into(),
            html: Some("<b>Example</b>".into()),
            uri: Some("https://example.org/".into()),
        };
        let sources = representations(&clip);
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].mime_type, MimeType::Text);
        assert_eq!(sources[0].source, Source::Bytes(b"Example"[..].into()));
        assert_eq!(sources[1].mime_type, MimeType::Specific("text/html".into()));
        assert_eq!(
            sources[2].mime_type,
            MimeType::Specific("text/uri-list".into())
        );
    }

    #[test]
    fn utf8_selection_preserves_the_offered_spelling() {
        let types = [
            "text/plain".into(),
            "text/plain; charset=UTF-8".into(),
            "text/html;charset=latin1".into(),
        ];
        assert_eq!(
            text_type(&types, "text/plain"),
            Some("text/plain; charset=UTF-8")
        );
        assert_eq!(text_type(&types, "text/html"), None);
    }

    #[test]
    fn file_clipboard_requires_one_unambiguous_local_uri() {
        assert_eq!(
            file_uri("# comment\r\nfile:///tmp/a%20b\r\n"),
            Ok(Some("/tmp/a b".into()))
        );
        assert_eq!(file_uri("https://example.org/"), Ok(None));
        for value in [
            "file:///tmp/a\nfile:///tmp/b",
            "https://example.org/\nFILE:///tmp/b",
            "file:///tmp/a\nhttps://example.org/",
            "file://remote/tmp/a",
            "file:///tmp/a#fragment",
        ] {
            assert!(file_uri(value).is_err());
        }
    }

    #[test]
    fn only_single_web_uris_can_be_attached_to_text() {
        assert_eq!(
            web_uri("# comment\r\nhttps://example.org/a#b\r\n").as_deref(),
            Some("https://example.org/a#b")
        );
        for value in [
            "file:///etc/hosts",
            "content://photo",
            "https://a/\nhttps://b/",
            "https://a/ invalid",
        ] {
            assert_eq!(web_uri(value), None);
        }
    }
}
