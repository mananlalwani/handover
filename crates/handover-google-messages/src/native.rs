//! Bounded local stdin/stdout transport for Google Messages setup and auth probes.

use std::{future::Future, io, time::Duration};

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::{BrowserProof, ProbeError, ProbeResult, RpcReason, RpcStatus, probe};

const MAX_REQUEST_BYTES: usize = 32 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024;
// A 2-KiB description can expand sixfold when JSON escapes control bytes.
const MAX_LOCAL_RESPONSE_BYTES: usize = 16 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize)]
#[serde(untagged)]
enum HostResponse {
    Success {
        ok: bool,
        sources: usize,
    },
    Failure {
        ok: bool,
        error: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rpc_status: Option<RpcStatus>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rpc_reason: Option<RpcReason>,
        #[serde(skip_serializing_if = "Option::is_none")]
        local_description: Option<String>,
    },
}

/// One local stdin/stdout authentication check. No registration, persistence,
/// pairing, or daemon login is allowed through this entry point.
pub async fn run_local_read_only<R, W>(reader: R, writer: W) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    run_framed_probe(
        reader,
        writer,
        READ_TIMEOUT,
        PROBE_TIMEOUT,
        |proof| async move {
            if proof.kind != "gaia_lookup_with_cookies" {
                return Err(ProbeError::InvalidBootstrap);
            }
            probe(proof).await
        },
    )
    .await
}

async fn run_framed_probe<R, W, F, Fut>(
    mut reader: R,
    mut writer: W,
    read_timeout: Duration,
    probe_timeout: Duration,
    probe_fn: F,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: FnOnce(BrowserProof) -> Fut,
    Fut: Future<Output = Result<ProbeResult, ProbeError>>,
{
    let response = match tokio::time::timeout(read_timeout, read_proof(&mut reader)).await {
        Err(_) => failure("timeout", None),
        Ok(Err(code)) => failure(code, None),
        Ok(Ok(proof)) => match tokio::time::timeout(probe_timeout, probe_fn(proof)).await {
            Err(_) => failure("timeout", None),
            Ok(Err(error)) => HostResponse::Failure {
                ok: false,
                error: error.code(),
                http_status: error.http_status(),
                rpc_status: error.rpc_status(),
                rpc_reason: error.rpc_reason(),
                local_description: error.local_description().map(str::to_owned),
            },
            Ok(Ok(result)) => HostResponse::Success {
                ok: true,
                sources: result.sources,
            },
        },
    };
    write_response(&mut writer, response).await
}

pub(crate) async fn read_proof<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<BrowserProof, &'static str> {
    let mut length = [0_u8; 4];
    reader
        .read_exact(&mut length)
        .await
        .map_err(|_| "invalid_frame")?;
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_REQUEST_BYTES {
        return Err("invalid_frame");
    }
    let mut payload = Zeroizing::new(vec![0; length]);
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|_| "invalid_frame")?;
    serde_json::from_slice(&payload).map_err(|_| "invalid_bootstrap")
}

/// Local setup progress is public ceremony/status text only, never proof bytes.
pub async fn run_local_setup<R, W>(mut reader: R, mut writer: W) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let proof = tokio::time::timeout(READ_TIMEOUT, read_proof(&mut reader)).await;
    let proof = match proof {
        Ok(Ok(proof)) => proof,
        _ => {
            return write_setup_event(
                &mut writer,
                serde_json::json!({"status":"failed","message":"Invalid setup proof."}),
            )
            .await;
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let work = crate::setup::connect(proof, move |progress| {
        tx.try_send(progress).map_err(|_| ProbeError::NativeError)
    });
    tokio::pin!(work);
    let result = loop {
        tokio::select! {
            result = &mut work => break result,
            Some(progress) = rx.recv() => write_setup_progress(&mut writer, progress).await?,
        }
    };
    while let Ok(progress) = rx.try_recv() {
        write_setup_progress(&mut writer, progress).await?;
    }
    let event = match result {
        Ok(account) => serde_json::json!({"status":"saved","account":account,
            "message":"Account credentials saved. Waiting for Handover to reconnect."}),
        Err(error) => serde_json::json!({"status":"failed","error":error.code(),
            "message":"Setup did not complete. Check phone pairing state before trying again."}),
    };
    write_setup_event(&mut writer, event).await
}

async fn write_setup_progress<W: AsyncWrite + Unpin>(
    writer: &mut W,
    progress: crate::login::LoginProgress,
) -> io::Result<()> {
    use crate::login::LoginProgress;
    let verification = match &progress {
        LoginProgress::Verification(symbol) => Some(symbol.clone()),
        _ => None,
    };
    let message = match progress {
        LoginProgress::Ready => "Account registration verified.".to_owned(),
        LoginProgress::RegistrationVerified => {
            "Account verified. Starting phone pairing.".to_owned()
        }
        LoginProgress::InitialSendAccepted | LoginProgress::InitialAcknowledgementAccepted => {
            "Waiting for the phone pairing handshake.".to_owned()
        }
        LoginProgress::FinalSendAccepted => "Waiting for confirmation on your phone.".to_owned(),
        LoginProgress::Verification(symbol) => format!("Confirm {symbol} on your phone."),
    };
    write_setup_event(
        writer,
        serde_json::json!({"status":"progress","message":message,"verification":verification}),
    )
    .await
}

async fn write_setup_event<W: AsyncWrite + Unpin>(
    writer: &mut W,
    event: serde_json::Value,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&event).map_err(io::Error::other)?;
    if bytes.len() > 1024 {
        return Err(io::Error::other("setup status exceeds bound"));
    }
    bytes.push(b'\n');
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::other("setup status write timeout"))?
}

async fn write_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: HostResponse,
) -> io::Result<()> {
    let limit = match &response {
        HostResponse::Failure {
            local_description: Some(_),
            ..
        } => MAX_LOCAL_RESPONSE_BYTES,
        _ => MAX_RESPONSE_BYTES,
    };
    let payload = serde_json::to_vec(&response)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "response_encoding_failed"))?;
    if payload.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response_too_large",
        ));
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "response_too_large"))?;
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&length.to_ne_bytes()).await?;
        writer.write_all(&payload).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "response_timeout"))??;
    Ok(())
}

fn failure(code: &'static str, http_status: Option<u16>) -> HostResponse {
    HostResponse::Failure {
        ok: false,
        error: code,
        http_status,
        rpc_status: None,
        rpc_reason: None,
        local_description: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut bytes = (payload.len() as u32).to_ne_bytes().to_vec();
        bytes.extend_from_slice(payload);
        bytes
    }

    async fn response(mut reader: impl AsyncRead + Unpin) -> Value {
        let mut length = [0; 4];
        reader.read_exact(&mut length).await.unwrap();
        let length = u32::from_ne_bytes(length) as usize;
        assert!(length <= MAX_LOCAL_RESPONSE_BYTES);
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload).await.unwrap();
        serde_json::from_slice(&payload).unwrap()
    }

    fn proof_json(extra: &str) -> Vec<u8> {
        format!(
            "{{\"type\":\"gaia_lookup\",\"endpoint\":\"https://example.test/\",\
             \"origin\":\"https://messages.google.com\",\"authorization\":\"redacted\",\
             \"api_key\":\"redacted\",\"auth_user\":null{extra}}}"
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn setup_verification_is_separate_from_subsequent_status_text() {
        use crate::login::LoginProgress;
        let mut output = Vec::new();
        write_setup_progress(&mut output, LoginProgress::Verification("🧺".into()))
            .await
            .unwrap();
        write_setup_progress(&mut output, LoginProgress::InitialAcknowledgementAccepted)
            .await
            .unwrap();
        write_setup_progress(&mut output, LoginProgress::FinalSendAccepted)
            .await
            .unwrap();
        let events: Vec<Value> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(events[0]["verification"], "🧺");
        assert!(events[1]["verification"].is_null());
        assert!(events[2]["verification"].is_null());
        assert_eq!(events[2]["status"], "progress");
    }

    #[tokio::test]
    async fn local_read_only_rejects_every_side_effect_mode() {
        for kind in [
            "gaia_register",
            "gaia_login",
            "gaia_pairing_start",
            "gaia_pairing",
        ] {
            let proof = BrowserProof {
                kind: kind.into(),
                endpoint: "https://instantmessaging-pa.googleapis.com".into(),
                origin: "https://messages.google.com".into(),
                authorization: "Bearer synthetic".into(),
                api_key: "synthetic".into(),
                auth_user: Some("0".into()),
                service_cookie: Some("SID=synthetic".into()),
                account_email: Some("person@example.test".into()),
                browser_request: None,
            };
            let payload = serde_json::to_vec(&proof).unwrap();
            let (host_reader, mut client_writer) = duplex(4096);
            let (host_writer, client_reader) = duplex(4096);
            client_writer.write_all(&frame(&payload)).await.unwrap();
            let task = tokio::spawn(run_local_read_only(host_reader, host_writer));
            let result = response(client_reader).await;
            task.await.unwrap().unwrap();
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"], "invalid_bootstrap");
        }
    }

    #[tokio::test]
    async fn framed_probe_handles_success_errors_bounds_and_timeouts() {
        let (host_reader, mut client_writer) = duplex(4096);
        let (host_writer, mut client_reader) = duplex(4096);
        client_writer
            .write_all(&frame(&proof_json("")))
            .await
            .unwrap();
        let task = tokio::spawn(run_framed_probe(
            host_reader,
            host_writer,
            Duration::from_secs(1),
            Duration::from_secs(1),
            |_| async { Ok(ProbeResult { sources: 2 }) },
        ));
        assert_eq!(
            response(&mut client_reader).await,
            serde_json::json!({"ok":true,"sources":2})
        );
        task.await.unwrap().unwrap();

        for (payload, expected) in [
            (
                proof_json(",\"secret\":\"do-not-echo\""),
                "invalid_bootstrap",
            ),
            (vec![0; MAX_REQUEST_BYTES + 1], "invalid_frame"),
        ] {
            let (host_reader, mut client_writer) = duplex(MAX_REQUEST_BYTES + 16);
            let (host_writer, mut client_reader) = duplex(4096);
            client_writer.write_all(&frame(&payload)).await.unwrap();
            let task = tokio::spawn(run_framed_probe(
                host_reader,
                host_writer,
                Duration::from_secs(1),
                Duration::from_secs(1),
                |_| async { Ok(ProbeResult { sources: 1 }) },
            ));
            let result = response(&mut client_reader).await;
            assert_eq!(result["error"], expected);
            assert!(!result.to_string().contains("do-not-echo"));
            task.await.unwrap().unwrap();
        }

        let (host_reader, mut client_writer) = duplex(4096);
        let (host_writer, mut client_reader) = duplex(4096);
        client_writer.write_all(&[12, 0]).await.unwrap();
        let task = tokio::spawn(run_framed_probe(
            host_reader,
            host_writer,
            Duration::from_millis(20),
            Duration::from_millis(20),
            |_| async { Ok(ProbeResult { sources: 1 }) },
        ));
        assert_eq!(response(&mut client_reader).await["error"], "timeout");
        task.await.unwrap().unwrap();

        let (host_reader, mut client_writer) = duplex(4096);
        let (host_writer, mut client_reader) = duplex(16 * 1024);
        client_writer
            .write_all(&frame(&proof_json("")))
            .await
            .unwrap();
        let task = tokio::spawn(run_framed_probe(
            host_reader,
            host_writer,
            Duration::from_secs(1),
            Duration::from_secs(1),
            |_| async {
                Err(ProbeError::HttpErrorForLocalInspection(
                    400,
                    Some(RpcStatus::InvalidArgument),
                    None,
                    crate::LocalDescription("\u{0001}".repeat(2048)),
                ))
            },
        ));
        let result = response(&mut client_reader).await;
        assert_eq!(result["local_description"].as_str().unwrap().len(), 2048);
        task.await.unwrap().unwrap();
    }
}
