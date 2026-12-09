use super::*;
use base64::engine::general_purpose::STANDARD;
use crypto_provider_rustcrypto::RustCryptoImpl;
use prost::Message;
use rand::{SeedableRng, rngs::StdRng};
use serde_json::{Value, json};
use std::collections::HashSet;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use ukey2_rs::{HandshakeImplementation, StateMachine, Ukey2ServerStage1};

fn registration() -> UnpairedRegistration {
    crate::registration::RegistrationAttempt::prepare()
        .unwrap()
        .accept_response(
            br#"[[],"c3ludGhldGljLWlk",null,["c3ludGhldGljLXRva2Vu","3600000000"]]"#,
            Duration::from_secs(3600),
        )
        .unwrap()
}

fn proof(kind: &str) -> BrowserProof {
    BrowserProof {
        kind: kind.into(),
        endpoint: crate::ENDPOINTS[0].into(),
        origin: crate::ORIGIN_VALUE.into(),
        authorization: "Bearer synthetic".into(),
        api_key: "synthetic-key".into(),
        auth_user: Some("0".into()),
        service_cookie: Some("SID=synthetic".into()),
        account_email: Some("person@example.test".into()),
        browser_request: None,
    }
}

fn bundle(proof: &BrowserProof) -> String {
    let mut data = LOGIN_MAGIC.to_vec();
    data.extend(serde_json::to_vec(proof).unwrap());
    general_purpose::STANDARD.encode(data)
}

#[test]
fn bundle_binds_the_alias_and_rejects_invalid_credentials_before_network() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("sessions"));
    let registration = registration();
    registration.persist_pending(&store).unwrap();
    let account = registration.handover_account_id();
    let valid = bundle(&proof("gaia_login"));
    let login = LoginBootstrap::from_bundle(account, &valid, &store).unwrap();
    assert!(!login.start_pairing);
    assert_eq!(format!("{login:?}"), "LoginBootstrap { redacted }");
    assert!(matches!(
        LoginBootstrap::from_bundle("other", &valid, &store),
        Err(ProbeError::NoPendingRegistration)
    ));
    for invalid in [
        "".to_owned(),
        general_purpose::STANDARD.encode(b"opaque bytes"),
        "A".repeat(MAX_BUNDLE_BYTES + 1),
    ] {
        assert!(LoginBootstrap::from_bundle(account, &invalid, &store).is_err());
    }
    let mut invalid = proof("gaia_pairing_start");
    invalid.service_cookie = None;
    assert!(LoginBootstrap::from_bundle(account, &bundle(&invalid), &store).is_err());
    assert!(
        LoginBootstrap::from_bundle(account, &bundle(&proof("gaia_pairing_start")), &store)
            .unwrap()
            .start_pairing
    );
    // Nothing in proof validation rewrites a saved credential.
    assert_eq!(store.load_all().unwrap().len(), 1);
}

#[derive(Clone, Copy)]
enum Scenario {
    Success,
    ReadOnly,
    WrongAccount,
    RejectFinal,
    RejectSend,
    RejectReceive,
    EndReceive,
    RejectFinalAck,
    CancelOnPrompt,
    InactiveBootstrapReply,
    MatchedInvalidPayload,
}

fn source_body(wrong_account: bool) -> Vec<u8> {
    let web_id = if wrong_account {
        "another-web"
    } else {
        "synthetic-id"
    };
    serde_json::to_vec(&json!([
        [],
        null,
        [
            null,
            null,
            [
                [general_purpose::STANDARD.encode(web_id), null, 3],
                [
                    general_purpose::STANDARD.encode("synthetic-phone"),
                    null,
                    1,
                    null,
                    null,
                    null,
                    null,
                    general_purpose::STANDARD.encode([8, 1, 16, 1])
                ],
            ]
        ]
    ]))
    .unwrap()
}

// Independent test projections of only the fields needed by the mock phone.
#[derive(Message)]
struct Wrapper {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(int32, tag = "2")]
    kind: i32,
    #[prost(bytes = "vec", tag = "3")]
    body: Vec<u8>,
    #[prost(string, tag = "6")]
    session_id: String,
}
#[derive(Message)]
struct Handshake {
    #[prost(string, tag = "1")]
    pairing_id: String,
    #[prost(bytes = "vec", tag = "4")]
    bytes: Vec<u8>,
}
#[derive(Message)]
struct InitialResponse {
    #[prost(bool, tag = "3")]
    confirmation: bool,
    #[prost(string, tag = "4")]
    pairing_id: String,
    #[prost(bytes = "vec", tag = "5")]
    bytes: Vec<u8>,
    #[prost(int32, tag = "6")]
    auth_revision: i32,
    #[prost(int32, tag = "7")]
    key_revision: i32,
}
#[derive(Message)]
struct FinalResponse {
    #[prost(int32, tag = "1")]
    status: i32,
    #[prost(string, tag = "4")]
    pairing_id: String,
}
#[derive(Message)]
struct Response {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(int32, tag = "4")]
    kind: i32,
    #[prost(bytes = "vec", tag = "5")]
    body: Vec<u8>,
    #[prost(bool, tag = "9")]
    inactive: bool,
    #[prost(bool, tag = "6")]
    counted_response: bool,
    #[prost(int32, tag = "7")]
    response_count: i32,
}

async fn request(socket: &mut TcpStream) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut byte = [0];
        assert_eq!(socket.read(&mut byte).await.unwrap(), 1);
        bytes.push(byte[0]);
        assert!(bytes.len() <= 64 * 1024);
        if bytes.ends_with(b"\r\n\r\n") {
            break bytes.len();
        }
    };
    let header = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
    let length: usize = header
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap();
    assert!(length <= 64 * 1024);
    let mut body = vec![0; length];
    socket.read_exact(&mut body).await.unwrap();
    (
        header
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_owned(),
        body,
    )
}

async fn response(socket: &mut TcpStream, content_type: &str, body: &[u8]) {
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
}

async fn chunk(socket: &mut TcpStream, body: &[u8]) {
    socket
        .write_all(format!("{:x}\r\n", body.len()).as_bytes())
        .await
        .unwrap();
    socket.write_all(body).await.unwrap();
    socket.write_all(b"\r\n").await.unwrap();
}

fn record(id: &str, response: Response) -> Vec<u8> {
    let mut message = vec![Value::Null; 17];
    message[0] = json!(id);
    message[1] = json!(19);
    message[11] = json!(general_purpose::STANDARD.encode(response.encode_to_vec()));
    message[16] = json!(general_purpose::STANDARD.encode("synthetic-phone"));
    serde_json::to_vec(&json!([[], message])).unwrap()
}

async fn mock(
    scenario: Scenario,
    expected_device: Value,
) -> (PairingHttp, tokio::task::JoinHandle<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (path, body) = request(&mut socket).await;
        assert_eq!(path, crate::SIGN_IN_PATH);
        let lookup: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(lookup[1], expected_device);
        assert_eq!(lookup[2], 1);
        response(
            &mut socket,
            "application/json+protobuf",
            &source_body(matches!(scenario, Scenario::WrongAccount)),
        )
        .await;
        if matches!(scenario, Scenario::ReadOnly | Scenario::WrongAccount) {
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
            return None;
        }
        let (mut receive_socket, _) = listener.accept().await.unwrap();
        let (path, receive_body) = request(&mut receive_socket).await;
        let receive_request: Value = serde_json::from_slice(&receive_body).unwrap();
        assert_eq!(
            receive_request[0][5],
            general_purpose::STANDARD.encode("synthetic-token")
        );
        assert_eq!(
            path,
            crate::RECEIVE_MESSAGES_PATH,
            "receive must open before sending"
        );
        if matches!(scenario, Scenario::RejectReceive) {
            receive_socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json+protobuf\r\nContent-Length: 26\r\nConnection: close\r\n\r\n[16,\"PRIVATE_SERVER_TEXT\"]").await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "a rejected receive channel must prevent the initial send"
            );
            return None;
        }
        receive_socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json+protobuf\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
        if matches!(scenario, Scenario::EndReceive) {
            chunk(&mut receive_socket, b"[[],[16]]").await;
            receive_socket.write_all(b"0\r\n\r\n").await.unwrap();
            return None;
        }
        // A receive record with no selected event is a no-op, not failure.
        chunk(&mut receive_socket, b"[[[],").await;
        let (mut socket, _) = listener.accept().await.unwrap();
        let (path, body) = request(&mut socket).await;
        assert_eq!(path, crate::SEND_MESSAGE_PATH);
        if matches!(scenario, Scenario::RejectSend) {
            socket.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "failed sends are never retried"
            );
            return None;
        }
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            sent[2][5],
            general_purpose::STANDARD.encode("synthetic-token")
        );
        assert_eq!(sent[0], json!([16, "person@example.test", "GDitto"]));
        assert_eq!(
            sent[8],
            json!([general_purpose::STANDARD.encode("synthetic-phone")])
        );
        let wrapper = Wrapper::decode(
            general_purpose::STANDARD
                .decode(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()[1][11]
                        .as_str()
                        .unwrap(),
                )
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        assert_eq!(wrapper.kind, 44);
        assert!(wrapper.session_id.is_empty());
        let init = Handshake::decode(wrapper.body.as_slice()).unwrap();
        let mut rng = StdRng::from_entropy();
        let peer = Ukey2ServerStage1::<RustCryptoImpl<StdRng>>::from(
            HashSet::from(["AES_256_CBC-HMAC_SHA256".to_owned()]),
            HandshakeImplementation::PublicKeyInProtobuf,
        )
        .advance_state(&mut rng, &init.bytes)
        .unwrap();
        response(&mut socket, "application/json+protobuf", b"[]").await;
        // A stale reply must not consume this attempt or become an ACK.
        let stale = record(
            "stale-inbox",
            Response {
                id: "unrelated-request".into(),
                kind: 44,
                inactive: true,
                counted_response: true,
                response_count: 2,
                body: vec![1],
            },
        );
        chunk(&mut receive_socket, &stale).await;
        chunk(&mut receive_socket, b",").await;
        chunk(
            &mut receive_socket,
            &record(
                "initial-inbox",
                Response {
                    id: wrapper.id,
                    kind: 44,
                    inactive: matches!(scenario, Scenario::InactiveBootstrapReply),
                    counted_response: true,
                    response_count: 2,
                    body: if matches!(scenario, Scenario::MatchedInvalidPayload) {
                        Vec::new()
                    } else {
                        InitialResponse {
                            confirmation: true,
                            pairing_id: init.pairing_id.clone(),
                            bytes: peer.server_init_msg().to_vec(),
                            auth_revision: 1,
                            key_revision: 1,
                        }
                        .encode_to_vec()
                    },
                },
            ),
        )
        .await;
        if matches!(scenario, Scenario::MatchedInvalidPayload) {
            let mut byte = [0];
            assert_eq!(receive_socket.read(&mut byte).await.unwrap(), 0);
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "preemption must not be acknowledged or trigger confirmation"
            );
            return None;
        }
        if matches!(scenario, Scenario::CancelOnPrompt) {
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), receive_socket.read(&mut byte))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
            return None;
        }
        let (mut socket, _) = listener.accept().await.unwrap();
        let (path, body) = request(&mut socket).await;
        assert_eq!(path, crate::ACK_MESSAGES_PATH);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()[1],
            json!(["initial-inbox"])
        );
        response(&mut socket, "application/json+protobuf", b"[]").await;
        let (mut socket, _) = listener.accept().await.unwrap();
        let (path, body) = request(&mut socket).await;
        assert_eq!(path, crate::SEND_MESSAGE_PATH);
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            sent[2][5],
            general_purpose::STANDARD.encode("synthetic-token")
        );
        assert_eq!(sent[0], json!([16, "person@example.test", "GDitto"]));
        assert_eq!(
            sent[8],
            json!([general_purpose::STANDARD.encode("synthetic-phone")])
        );
        let wrapper = Wrapper::decode(
            general_purpose::STANDARD
                .decode(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()[1][11]
                        .as_str()
                        .unwrap(),
                )
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        assert_eq!(wrapper.kind, 45);
        assert!(wrapper.session_id.is_empty());
        let finish = Handshake::decode(wrapper.body.as_slice()).unwrap();
        assert_eq!(finish.pairing_id, init.pairing_id);
        let peer = peer.advance_state(&mut rng, &finish.bytes).unwrap();
        let auth = peer
            .completed_handshake()
            .auth_string::<RustCryptoImpl<StdRng>>()
            .derive_array::<32>()
            .unwrap();
        let expected_symbol = crate::pairing::verification::revision_one(&auth)
            .as_str()
            .to_owned();
        response(&mut socket, "application/json+protobuf", b"[]").await;
        chunk(&mut receive_socket, b",").await;
        chunk(
            &mut receive_socket,
            &record(
                "final-inbox",
                Response {
                    id: wrapper.id,
                    kind: 45,
                    inactive: false,
                    counted_response: false,
                    response_count: 1,
                    body: FinalResponse {
                        status: i32::from(matches!(scenario, Scenario::RejectFinal)),
                        pairing_id: finish.pairing_id,
                    }
                    .encode_to_vec(),
                },
            ),
        )
        .await;
        if matches!(scenario, Scenario::RejectFinal) {
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "rejected phone replies are not acknowledged"
            );
        } else {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (path, body) = request(&mut socket).await;
            assert_eq!(path, crate::ACK_MESSAGES_PATH);
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()[1],
                json!(["final-inbox"])
            );
            if matches!(scenario, Scenario::RejectFinalAck) {
                socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), listener.accept())
                        .await
                        .is_err(),
                    "failed ACKs are never retried automatically"
                );
            } else {
                response(&mut socket, "application/json+protobuf", b"[]").await;
            }
        }
        // Ending a ceremony cancels receive instead of leaving an orphan.
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), receive_socket.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        Some(expected_symbol)
    });
    let http = PairingHttp {
        short: crate::client(false).unwrap(),
        stream: crate::client(false).unwrap(),
        endpoint,
    };
    (http, server)
}

async fn exercise(
    scenario: Scenario,
    start_pairing: bool,
) -> (
    Result<LoginOutcome, ProbeError>,
    Vec<LoginProgress>,
    Option<String>,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("sessions"));
    let registration = registration();
    registration.persist_pending(&store).unwrap();
    let (transport, server) = mock(scenario, registration.lookup_request()[1].clone()).await;
    let login = LoginBootstrap {
        proof: proof("gaia_pairing"),
        registration,
        start_pairing,
        store: store.clone(),
    };
    let mut progress = Vec::new();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        login.run_with_transport(transport, |event| {
            let verification = matches!(event, LoginProgress::Verification(_));
            progress.push(event);
            if matches!(scenario, Scenario::CancelOnPrompt) && verification {
                return Err(ProbeError::NativeError);
            }
            Ok(())
        }),
    )
    .await
    .expect("local ceremony must finish");
    let expected = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    if let Ok(LoginOutcome::PhoneConfirmed { pairing, .. }) = &result {
        let restored = ConfirmedPairing::restore_all(&store).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].account_id(), pairing.account_id());
        let encrypted = pairing.encrypt(b"synthetic restart test").unwrap();
        assert_eq!(
            restored[0]
                .pairing
                .decrypt_payload(encrypted.as_bytes())
                .unwrap()
                .as_bytes(),
            b"synthetic restart test"
        );
        let session = crate::session::RecoveredSession::from_credentials(
            ConfirmedPairing::restore_all(&store).unwrap().remove(0),
            proof("gaia_pairing"),
        )
        .unwrap();
        assert_eq!(format!("{session:?}"), "RecoveredSession { redacted }");
        let activation = session.prepare_activation().unwrap();
        assert_eq!(format!("{activation:?}"), "SessionRequest { redacted }");
        let body: Value = serde_json::from_slice(activation.body().unwrap()).unwrap();
        assert!(body[4].is_null(), "activation must omit delivery TTL");
        let wrapper = STANDARD.decode(body[1][11].as_str().unwrap()).unwrap();
        let wrapper = ActivationWrapper::decode(wrapper.as_slice()).unwrap();
        assert_eq!(wrapper.action, 16);
        assert_eq!(wrapper.request_id, wrapper.session_id);
        assert!(uuid::Uuid::parse_str(&wrapper.session_id).is_ok());
        let payload = pairing.pairing.decrypt_payload(&wrapper.encrypted).unwrap();
        let payload = ActivationTimestamp::decode(payload.as_bytes()).unwrap();
        assert!(payload.millis > 0);
        let next = session.prepare_activation().unwrap();
        assert_ne!(
            activation.body().unwrap(),
            next.body().unwrap(),
            "encryption must have fresh counters"
        );
        for (_, record) in store.confirmed_store().unwrap().load_all().unwrap() {
            for secret in [
                b"person@example.test".as_slice(),
                b"SID=synthetic",
                b"Bearer synthetic",
            ] {
                assert!(
                    !record
                        .as_bytes()
                        .windows(secret.len())
                        .any(|window| window == secret)
                );
            }
        }
        assert!(
            LoginBootstrap::from_bundle(
                pairing.account_id(),
                &bundle(&proof("gaia_pairing_start")),
                &store
            )
            .is_err()
        );
        restored[0].forget(&store).unwrap();
        assert!(ConfirmedPairing::restore_all(&store).unwrap().is_empty());
        assert!(
            UnpairedRegistration::restore_all_pending(&store)
                .unwrap()
                .is_empty()
        );
    } else {
        assert!(ConfirmedPairing::restore_all(&store).unwrap().is_empty());
    }
    (result, progress, expected)
}

#[tokio::test]
async fn pairing_runs_over_http_with_a_mock_phone_and_only_validated_acknowledgements() {
    let (result, progress, expected) = exercise(Scenario::Success, true).await;
    let LoginOutcome::PhoneConfirmed {
        pairing: confirmed,
        acknowledgement_accepted: true,
        ..
    } = result.unwrap()
    else {
        panic!("phone did not confirm");
    };
    assert_eq!(
        progress,
        [
            LoginProgress::RegistrationVerified,
            LoginProgress::InitialSendAccepted,
            LoginProgress::Verification(expected.unwrap()),
            LoginProgress::InitialAcknowledgementAccepted,
            LoginProgress::FinalSendAccepted
        ]
    );
    assert!(
        !confirmed
            .encrypt(b"synthetic offline payload")
            .unwrap()
            .as_bytes()
            .is_empty()
    );
    assert_eq!(format!("{confirmed:?}"), "ConfirmedPairing { redacted }");
}

#[tokio::test]
async fn readiness_only_reads_and_another_account_never_opens_receive() {
    let (result, progress, _) = exercise(Scenario::ReadOnly, false).await;
    assert!(matches!(result, Ok(LoginOutcome::Ready)));
    assert_eq!(progress, [LoginProgress::Ready]);
    let (result, progress, _) = exercise(Scenario::WrongAccount, true).await;
    assert!(matches!(
        result,
        Err(ProbeError::RegistrationAccountMismatch)
    ));
    assert!(progress.is_empty());
}

#[tokio::test]
async fn rejection_and_stream_failure_never_create_confirmed_state_or_retry() {
    for (scenario, expected) in [
        (Scenario::RejectFinal, "pairing_failed"),
        (Scenario::RejectSend, "http_error"),
        (Scenario::EndReceive, "receive_failed"),
    ] {
        let (result, _, _) = exercise(scenario, true).await;
        let code = result.unwrap_err().code();
        if matches!(scenario, Scenario::EndReceive) {
            // This peer closes the receive stream and its listener together.
            // Either receive EOF or the concurrent send connection can fail first.
            assert!(matches!(code, "receive_failed" | "rpc_error" | "network"));
        } else {
            assert_eq!(code, expected);
        }
    }
}
#[tokio::test]
async fn final_ack_failure_keeps_confirmed_keys_and_prevents_repairing() {
    let (result, progress, _) = exercise(Scenario::RejectFinalAck, true).await;
    assert!(matches!(
        result,
        Ok(LoginOutcome::PhoneConfirmed {
            acknowledgement_accepted: false,
            ..
        })
    ));
    assert_eq!(progress.len(), 5);
}

#[tokio::test]
async fn canceled_prompt_closes_receive_before_ack_or_final_send() {
    let (result, progress, _) = exercise(Scenario::CancelOnPrompt, true).await;
    assert!(matches!(result, Err(ProbeError::NativeError)));
    assert_eq!(progress.len(), 3);
}

#[tokio::test]
async fn rejected_receive_preserves_http_status_and_prevents_send() {
    let (result, _, _) = exercise(Scenario::RejectReceive, true).await;
    assert_eq!(
        result.unwrap_err(),
        ProbeError::HttpErrorWithStatus(401, crate::RpcStatus::Unauthenticated)
    );
}

#[tokio::test]
async fn unpaired_inactive_reply_still_completes_authenticated_pairing() {
    let (result, _, _) = exercise(Scenario::InactiveBootstrapReply, true).await;
    assert!(result.is_ok(), "bootstrap has no active session to preempt");
}

#[tokio::test]
async fn correlated_invalid_payload_aborts_without_acknowledgement() {
    let (result, _, _) = exercise(Scenario::MatchedInvalidPayload, true).await;
    assert_eq!(
        result.unwrap_err(),
        ProbeError::ReceiveProtocol(ReceiveError::MissingPairingBody)
    );
}

#[derive(Message)]
struct ActivationWrapper {
    #[prost(string, tag = "1")]
    request_id: String,
    #[prost(int32, tag = "2")]
    action: i32,
    #[prost(bytes = "vec", tag = "5")]
    encrypted: Vec<u8>,
    #[prost(string, tag = "6")]
    session_id: String,
}
#[derive(Message)]
struct ActivationTimestamp {
    #[prost(int64, tag = "2")]
    millis: i64,
}

#[tokio::test]
async fn restored_startup_opens_receive_before_activation_and_rejects_wrong_account() {
    for (wrong, conversations, corrupt, paged, cycle, history, original) in [
        (false, false, false, false, false, false, false),
        (true, false, false, false, false, false, false),
        (false, true, false, false, false, false, false),
        (false, true, true, false, false, false, false),
        (false, true, false, true, false, false, false),
        (false, true, false, true, true, false, false),
        (false, true, false, false, false, true, false),
        (false, true, true, false, false, true, false),
        (false, true, false, false, false, true, true),
    ] {
        let (outcome, _, _) = exercise(Scenario::Success, true).await;
        let LoginOutcome::PhoneConfirmed { pairing, .. } = outcome.unwrap() else {
            panic!("mock phone must confirm")
        };
        let mut pages = Vec::new();
        for index in 0..if paged { 2 } else { 1 } {
            let mut bytes = if original {
                synthetic_media_page(false)
            } else if history {
                synthetic_history_page()
            } else {
                synthetic_conversation_page(26 + index)
            };
            if paged && (index == 0 || cycle) {
                // First-party cursor: conversation ID field 1, timestamp field 2.
                bytes.extend_from_slice(&[0x2a, 8, 0x0a, 4, b'n', b'e', b'x', b't', 0x10, 1]);
            }
            let mut encrypted = pairing.encrypt(&bytes).unwrap().as_bytes().to_vec();
            if corrupt {
                encrypted[0] ^= 1;
            }
            pages.push(encrypted);
        }
        let full_media = if original {
            #[derive(Message)]
            struct Page {
                #[prost(bytes = "vec", repeated, tag = "2")]
                messages: Vec<Vec<u8>>,
            }
            #[derive(Message)]
            struct Original {
                #[prost(bytes = "vec", tag = "1")]
                message: Vec<u8>,
            }
            let page = Page::decode(synthetic_media_page(true).as_slice()).unwrap();
            Some(
                pairing
                    .encrypt(
                        &Original {
                            message: page.messages[0].clone(),
                        }
                        .encode_to_vec(),
                    )
                    .unwrap()
                    .as_bytes()
                    .to_vec(),
            )
        } else {
            None
        };
        let session =
            crate::session::RecoveredSession::from_credentials(*pairing, proof("gaia_pairing"))
                .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (path, _) = request(&mut socket).await;
            assert_eq!(path, crate::SIGN_IN_PATH);
            response(
                &mut socket,
                "application/json+protobuf",
                &source_body(wrong),
            )
            .await;
            if wrong {
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), listener.accept())
                        .await
                        .is_err()
                );
                return;
            }
            let (mut receive, _) = listener.accept().await.unwrap();
            let (path, _) = request(&mut receive).await;
            assert_eq!(path, crate::RECEIVE_MESSAGES_PATH);
            receive.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json+protobuf\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            chunk(&mut receive, b"[[[],").await;
            let (mut send, _) = listener.accept().await.unwrap();
            let (path, body) = request(&mut send).await;
            assert_eq!(path, crate::SEND_MESSAGE_PATH);
            let body: Value = serde_json::from_slice(&body).unwrap();
            let wrapper = ActivationWrapper::decode(
                STANDARD
                    .decode(body[1][11].as_str().unwrap())
                    .unwrap()
                    .as_slice(),
            )
            .unwrap();
            assert_eq!(wrapper.action, 16);
            assert!(body[4].is_null());
            response(&mut send, "application/json+protobuf", b"[]").await;
            if conversations {
                for (index, encrypted_page) in pages.into_iter().enumerate() {
                    let (mut list, _) = listener.accept().await.unwrap();
                    let (path, body) = request(&mut list).await;
                    assert_eq!(path, crate::SEND_MESSAGE_PATH);
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body[1][22][1], if index == 0 && !history { 16 } else { 2 });
                    let wrapper = ActivationWrapper::decode(
                        STANDARD
                            .decode(body[1][11].as_str().unwrap())
                            .unwrap()
                            .as_slice(),
                    )
                    .unwrap();
                    assert_eq!(wrapper.action, if history { 2 } else { 1 });
                    response(&mut list, "application/json+protobuf", b"[]").await;
                    let rpc_reply = SessionResponse {
                        request_id: wrapper.request_id,
                        action: if history { 2 } else { 1 },
                        encrypted: encrypted_page,
                    };
                    let mut message = vec![Value::Null; 17];
                    message[0] = json!("session-reply");
                    message[1] = json!(19);
                    message[11] = json!(STANDARD.encode(rpc_reply.encode_to_vec()));
                    message[16] = json!(STANDARD.encode("synthetic-phone"));
                    if index > 0 {
                        chunk(&mut receive, b",").await;
                    }
                    chunk(
                        &mut receive,
                        &serde_json::to_vec(&json!([[], message])).unwrap(),
                    )
                    .await;
                    if corrupt || (cycle && index == 1) {
                        assert!(
                            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                                .await
                                .is_err(),
                            "invalid MAC must not be acknowledged"
                        );
                    } else if !original {
                        let (mut ack, _) = listener.accept().await.unwrap();
                        let (path, body) = request(&mut ack).await;
                        assert_eq!(path, crate::ACK_MESSAGES_PATH);
                        let body: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(body[1], json!(["session-reply"]));
                        response(&mut ack, "application/json+protobuf", b"[]").await;
                    }
                }
            }
            if let Some(full_media) = full_media {
                let (mut original_request, _) = listener.accept().await.unwrap();
                let (path, body) = request(&mut original_request).await;
                assert_eq!(path, crate::SEND_MESSAGE_PATH);
                let wrapper = rpc_request(&body);
                assert_eq!(wrapper.action, 36);
                response(&mut original_request, "application/json+protobuf", b"[]").await;
                rpc_push(
                    &mut receive,
                    &wrapper.request_id,
                    36,
                    full_media,
                    "original-media",
                    true,
                )
                .await;
                expect_ack(&listener, "original-media").await;
                expect_ack(&listener, "session-reply").await;
            }
            let mut byte = [0];
            assert_eq!(
                receive.read(&mut byte).await.unwrap(),
                0,
                "probe must cancel receive before returning"
            );
        });
        let fixture = synthetic_conversation_page(1);
        let model = crate::conversation::decode(session.account_id(), &fixture[2..]).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            if history {
                session
                    .history_at(&endpoint, crate::client(false).unwrap(), &model)
                    .await
                    .map(|page| {
                        if original {
                            assert_eq!(page.downloads.len(), 1);
                        }
                        Some(page.messages.len())
                    })
            } else {
                session
                    .probe_startup_at(
                        &endpoint,
                        crate::client(false).unwrap(),
                        crate::client(false).unwrap(),
                        conversations,
                    )
                    .await
                    .map(|page| page.map(|page| page.len()))
            }
        })
        .await
        .unwrap();
        if wrong {
            assert!(matches!(
                result,
                Err(ProbeError::RegistrationAccountMismatch)
            ));
        } else if corrupt {
            assert!(matches!(result, Err(ProbeError::ReceiveFailed)));
        } else if cycle {
            assert!(matches!(
                result,
                Err(ProbeError::SessionProtocol(
                    crate::session::SessionError::ConversationCursor
                ))
            ));
        } else {
            assert_eq!(
                result.unwrap(),
                conversations.then_some(if history {
                    1
                } else if paged {
                    27
                } else {
                    26
                })
            );
        }
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[derive(Message)]
struct SessionResponse {
    #[prost(string, tag = "1")]
    request_id: String,
    #[prost(int32, tag = "4")]
    action: i32,
    #[prost(bytes = "vec", tag = "8")]
    encrypted: Vec<u8>,
}

fn synthetic_conversation_page(count: usize) -> Vec<u8> {
    let mut page = Vec::new();
    for index in 0..count {
        let id = format!("thread-{index}");
        let mut record = vec![0x0a, id.len() as u8];
        record.extend(id.as_bytes());
        record.extend([0xa2, 0x01, 7, 0x0a, 5, 0x08, 1, 0x12, 1, b'p']);
        page.extend([0x12, record.len() as u8]);
        page.extend(record);
    }
    page
}

fn synthetic_media_page(original: bool) -> Vec<u8> {
    #[derive(Message)]
    struct Media {
        #[prost(int32, tag = "1")]
        kind: i32,
        #[prost(string, tag = "2")]
        blob: String,
        #[prost(string, tag = "4")]
        name: String,
        #[prost(int64, tag = "5")]
        size: i64,
        #[prost(string, tag = "9")]
        preview: String,
        #[prost(bytes = "vec", tag = "11")]
        key: Vec<u8>,
        #[prost(bytes = "vec", tag = "12")]
        preview_key: Vec<u8>,
        #[prost(string, tag = "14")]
        mime: String,
    }
    #[derive(Message)]
    struct Part {
        #[prost(string, tag = "1")]
        id: String,
        #[prost(message, optional, tag = "3")]
        media: Option<Media>,
    }
    #[derive(Message)]
    struct Status {
        #[prost(int32, tag = "2")]
        code: i32,
    }
    #[derive(Message)]
    struct Record {
        #[prost(string, tag = "1")]
        id: String,
        #[prost(message, optional, tag = "4")]
        status: Option<Status>,
        #[prost(string, tag = "7")]
        conversation: String,
        #[prost(string, tag = "9")]
        sender: String,
        #[prost(message, repeated, tag = "10")]
        parts: Vec<Part>,
    }
    #[derive(Message)]
    struct Page {
        #[prost(message, repeated, tag = "2")]
        records: Vec<Record>,
    }
    Page {
        records: vec![Record {
            id: "message".into(),
            conversation: "thread-0".into(),
            sender: "fixture-peer".into(),
            status: Some(Status { code: 100 }),
            parts: vec![Part {
                id: "media-part".into(),
                media: Some(Media {
                    kind: 3,
                    blob: if original {
                        "original-blob".into()
                    } else {
                        String::new()
                    },
                    name: "fixture.png".into(),
                    size: 100,
                    preview: "preview-blob".into(),
                    key: if original { vec![1; 32] } else { vec![] },
                    preview_key: vec![2; 32],
                    mime: "image/png".into(),
                }),
            }],
        }],
    }
    .encode_to_vec()
}

fn synthetic_history_page() -> Vec<u8> {
    synthetic_history_page_with_content(true)
}
fn synthetic_history_page_with_content(include_content: bool) -> Vec<u8> {
    #[derive(prost::Message)]
    struct Text {
        #[prost(string, tag = "1")]
        text: String,
    }
    #[derive(prost::Message)]
    struct Part {
        #[prost(message, optional, tag = "2")]
        text: Option<Text>,
    }
    #[derive(prost::Message)]
    struct Status {
        #[prost(int32, tag = "2")]
        code: i32,
    }
    #[derive(prost::Message)]
    struct Record {
        #[prost(message, optional, tag = "4")]
        status: Option<Status>,
        #[prost(string, tag = "1")]
        id: String,
        #[prost(string, tag = "7")]
        conversation: String,
        #[prost(string, tag = "9")]
        sender: String,
        #[prost(message, repeated, tag = "10")]
        parts: Vec<Part>,
    }
    #[derive(prost::Message)]
    struct Page {
        #[prost(message, repeated, tag = "2")]
        records: Vec<Record>,
    }
    Page {
        records: vec![Record {
            status: Some(Status {
                code: if include_content { 100 } else { 118 },
            }),
            id: if include_content {
                "message"
            } else {
                "unavailable"
            }
            .into(),
            conversation: "thread-0".into(),
            sender: "fixture-peer".into(),
            parts: if include_content {
                vec![Part {
                    text: Some(Text {
                        text: "Synthetic content".into(),
                    }),
                }]
            } else {
                Vec::new()
            },
        }],
    }
    .encode_to_vec()
}

#[tokio::test]
async fn update_observer_validates_pushes_and_closes_without_acknowledging() {
    for (corrupt, foreign, inactive, reject_callback, foreign_session) in [
        (false, false, false, false, false),
        (true, false, false, false, false),
        (false, true, false, false, false),
        (false, false, true, false, false),
        (false, false, false, true, false),
        (false, false, false, false, true),
    ] {
        let (outcome, _, _) = exercise(Scenario::Success, true).await;
        let LoginOutcome::PhoneConfirmed { pairing, .. } = outcome.unwrap() else {
            panic!("pairing");
        };
        let mut payload = vec![0x32, 2, 0x10, if inactive { 1 } else { 2 }];
        if !inactive {
            payload = vec![0x1a];
            let messages = synthetic_history_page();
            prost::encoding::encode_varint(messages.len() as u64, &mut payload);
            payload.extend_from_slice(&messages);
        }
        let mut encrypted = pairing.encrypt(&payload).unwrap().as_bytes().to_vec();
        if corrupt {
            encrypted[0] ^= 1;
        }
        let session =
            crate::session::RecoveredSession::from_credentials(*pairing, proof("gaia_pairing"))
                .unwrap();
        let fixture = synthetic_conversation_page(1);
        let model = crate::conversation::decode(session.account_id(), &fixture[2..]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut lookup, _) = listener.accept().await.unwrap();
            assert_eq!(request(&mut lookup).await.0, crate::SIGN_IN_PATH);
            response(
                &mut lookup,
                "application/json+protobuf",
                &source_body(false),
            )
            .await;
            let (mut receive, _) = listener.accept().await.unwrap();
            assert_eq!(request(&mut receive).await.0, crate::RECEIVE_MESSAGES_PATH);
            receive.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json+protobuf\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            chunk(&mut receive, b"[[[],").await;
            let (mut activation, _) = listener.accept().await.unwrap();
            let (path, body) = request(&mut activation).await;
            assert_eq!(path, crate::SEND_MESSAGE_PATH);
            let body: Value = serde_json::from_slice(&body).unwrap();
            let wrapper = ActivationWrapper::decode(
                STANDARD
                    .decode(body[1][11].as_str().unwrap())
                    .unwrap()
                    .as_slice(),
            )
            .unwrap();
            assert_eq!(wrapper.action, 16);
            response(&mut activation, "application/json+protobuf", b"[]").await;
            let rpc = SessionResponse {
                request_id: if foreign_session {
                    "foreign-session".into()
                } else {
                    wrapper.request_id
                },
                action: 16,
                encrypted,
            };
            let mut message = vec![Value::Null; 17];
            message[0] = json!("push-id");
            message[1] = json!(19);
            message[11] = json!(STANDARD.encode(rpc.encode_to_vec()));
            message[16] = json!(STANDARD.encode(if foreign {
                "foreign-phone"
            } else {
                "synthetic-phone"
            }));
            chunk(
                &mut receive,
                &serde_json::to_vec(&json!([[], message])).unwrap(),
            )
            .await;
            let mut byte = [0];
            assert_eq!(
                receive.read(&mut byte).await.unwrap(),
                0,
                "observer must close receive"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "observer must not ACK or retry"
            );
        });
        let mut count = 0;
        let result = session
            .observe_updates_at(
                &endpoint,
                crate::client(false).unwrap(),
                crate::client(false).unwrap(),
                vec![model],
                Duration::from_millis(100),
                |update| {
                    count += 1;
                    if inactive {
                        assert!(matches!(update, crate::updates::Update::Inactive));
                    } else {
                        let crate::updates::Update::Messages {
                            records: messages, ..
                        } = update
                        else {
                            panic!("messages");
                        };
                        assert_eq!(messages.len(), 1);
                        assert_eq!(messages[0].text.as_deref(), Some("Synthetic content"));
                    }
                    if reject_callback {
                        Err(ProbeError::NativeError)
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
        assert_eq!(count, usize::from(!corrupt && !foreign && !foreign_session));
        if corrupt || inactive || reject_callback {
            assert!(result.is_err());
        } else {
            result.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn live_session_shares_receive_with_history_and_requires_push_publication_before_ack() {
    use crate::session::{LiveCommand, LiveEvent};
    for (reject_push, send_code, renewal, unpair_ack_failure, unsupported_history) in [
        (false, 1_i32, false, false, false),
        (false, 1, false, true, false),
        (false, 2, false, false, false),
        (false, 5, false, false, false), // Explicit success without an assigned message ID.
        (false, 0, false, false, false),
        (false, -1, false, false, false),
        (true, 1, false, false, false),
        (false, 1, true, false, false),
        (false, 1, false, false, true),
    ] {
        let (outcome, _, _) = exercise(Scenario::Success, true).await;
        let LoginOutcome::PhoneConfirmed { pairing, .. } = outcome.unwrap() else {
            panic!("pairing");
        };
        let mut rcs_inventory = synthetic_conversation_page(1);
        rcs_inventory[1] += 3;
        rcs_inventory.extend_from_slice(&[0xb0, 0x01, 2]);
        rcs_inventory[1] += 2;
        rcs_inventory.extend_from_slice(&[0x30, 1]); // Initially unread.
        let inventory = pairing.encrypt(&rcs_inventory).unwrap().as_bytes().to_vec();
        let capability = pairing.encrypt(&[8, 1]).unwrap().as_bytes().to_vec();
        #[derive(prost::Message)]
        struct LookupPage {
            #[prost(bytes = "vec", repeated, tag = "2")]
            records: Vec<Vec<u8>>,
        }
        #[derive(prost::Message)]
        struct LookupResponse {
            #[prost(bytes = "vec", tag = "1")]
            message: Vec<u8>,
        }
        let original_record = LookupPage::decode(synthetic_history_page().as_slice())
            .unwrap()
            .records
            .remove(0);
        let original_response = pairing
            .encrypt(
                &LookupResponse {
                    message: original_record,
                }
                .encode_to_vec(),
            )
            .unwrap()
            .as_bytes()
            .to_vec();
        let missing_response = Vec::new();
        let mark_read_reply = Vec::new(); // Observed correlated bodyless completion.
        let mut read_inventory = rcs_inventory.clone();
        read_inventory[0] = 0x0a; // Action 43 (GetConversation) returns the conversation at field 1.
        if !unpair_ack_failure {
            read_inventory[1] -= 2;
            read_inventory.truncate(read_inventory.len() - 2); // Phone now reports the zero default.
        }
        let read_inventory = pairing
            .encrypt(&read_inventory)
            .unwrap()
            .as_bytes()
            .to_vec();
        let send_reply = if send_code == 5 {
            vec![0x18, 1]
        } else {
            vec![0x12, 1, b's', 0x18, send_code.max(0) as u8]
        };
        let sent = pairing.encrypt(&send_reply).unwrap().as_bytes().to_vec();
        let mut history_payload = synthetic_history_page_with_content(!unsupported_history);
        if unsupported_history {
            history_payload.extend(synthetic_history_page_with_content(true));
        }
        let history = pairing
            .encrypt(&history_payload)
            .unwrap()
            .as_bytes()
            .to_vec();
        let presence = pairing
            .encrypt(&[0x3a, 3, 0x0a, 1, b'x'])
            .unwrap()
            .as_bytes()
            .to_vec();
        let active = pairing
            .encrypt(&[0x32, 2, 0x10, 2])
            .unwrap()
            .as_bytes()
            .to_vec();
        let mut payload = vec![0x1a];
        let records = synthetic_history_page();
        prost::encoding::encode_varint(records.len() as u64, &mut payload);
        payload.extend_from_slice(&records);
        let pushed = pairing.encrypt(&payload).unwrap().as_bytes().to_vec();
        let records = synthetic_history_page_with_content(false);
        let mut unsupported_payload = vec![0x1a];
        prost::encoding::encode_varint(records.len() as u64, &mut unsupported_payload);
        unsupported_payload.extend_from_slice(&records);
        let unsupported = pairing
            .encrypt(&unsupported_payload)
            .unwrap()
            .as_bytes()
            .to_vec();
        let mutation_success = pairing.encrypt(&[8, 1]).unwrap().as_bytes().to_vec();
        let mutation_rejection = pairing.encrypt(&[8, 2]).unwrap().as_bytes().to_vec();
        let session =
            crate::session::RecoveredSession::from_credentials(*pairing, proof("gaia_pairing"))
                .unwrap();
        let fixture = synthetic_conversation_page(1);
        let model = crate::conversation::decode(session.account_id(), &fixture[2..]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (checked_tx, checked_rx) = tokio::sync::oneshot::channel();
        let (presence_tx, presence_rx) = tokio::sync::oneshot::channel();
        let (send_checked_tx, send_checked_rx) = tokio::sync::oneshot::channel();
        let (gate_checked_tx, gate_checked_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut lookup, _) = listener.accept().await.unwrap();
            assert_eq!(request(&mut lookup).await.0, crate::SIGN_IN_PATH);
            response(
                &mut lookup,
                "application/json+protobuf",
                &source_body(false),
            )
            .await;
            let (mut receive, _) = listener.accept().await.unwrap();
            assert_eq!(request(&mut receive).await.0, crate::RECEIVE_MESSAGES_PATH);
            receive.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json+protobuf\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
            chunk(&mut receive, b"[[[],").await;
            let (mut activation, _) = listener.accept().await.unwrap();
            let (path, body) = request(&mut activation).await;
            assert_eq!(path, crate::SEND_MESSAGE_PATH);
            let wrapper = rpc_request(&body);
            assert_eq!(wrapper.action, 16);
            let session_id = wrapper.request_id;
            response(&mut activation, "application/json+protobuf", b"[]").await;
            let (mut list, _) = listener.accept().await.unwrap();
            let (path, body) = request(&mut list).await;
            assert_eq!(path, crate::SEND_MESSAGE_PATH);
            let wrapper = rpc_request(&body);
            assert_eq!(wrapper.action, 1);
            response(&mut list, "application/json+protobuf", b"[]").await;
            if unsupported_history {
                for i in 0..5 {
                    rpc_push(
                        &mut receive,
                        &session_id,
                        16,
                        unsupported.clone(),
                        &format!("startup-burst-{i}"),
                        i > 0,
                    )
                    .await;
                }
            }
            rpc_push(
                &mut receive,
                &wrapper.request_id,
                1,
                inventory,
                "inventory",
                unsupported_history,
            )
            .await;
            expect_ack(&listener, "inventory").await;
            let (mut capabilities, _) = listener.accept().await.unwrap();
            let wrapper = rpc_request(&request(&mut capabilities).await.1);
            assert_eq!(wrapper.action, 31);
            assert!(
                wrapper.encrypted.is_empty(),
                "the first-party capability request has an empty payload, not an encrypted empty envelope"
            );
            response(&mut capabilities, "application/json+protobuf", b"[]").await;
            rpc_push(&mut receive, &session_id, 16, active, "active", true).await;
            tokio::time::timeout(Duration::from_secs(1), expect_ack(&listener, "active"))
                .await
                .expect("startup activation must not wait for the capability reply");
            rpc_push(
                &mut receive,
                &wrapper.request_id,
                31,
                capability,
                "capabilities",
                true,
            )
            .await;
            expect_ack(&listener, "capabilities").await;
            if renewal {
                let mut byte = [0];
                assert_eq!(receive.read(&mut byte).await.unwrap(), 0);
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), listener.accept())
                        .await
                        .is_err(),
                    "rotation must close the old stream without retrying a request"
                );
                return;
            }
            rpc_push(
                &mut receive,
                &session_id,
                16,
                unsupported,
                "unsupported-content",
                true,
            )
            .await;
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "unsupported content must stay unacknowledged"
            );
            rpc_push(&mut receive, &session_id, 16, pushed, "message-push", true).await;
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "a decoded push must wait for publication before ACK"
            );
            checked_tx.send(()).unwrap();
            if !reject_push {
                expect_ack(&listener, "message-push").await;
                let (mut read, _) = listener.accept().await.unwrap();
                let (path, body) = request(&mut read).await;
                assert_eq!(
                    path,
                    crate::SEND_MESSAGE_PATH,
                    "history must reuse receive, not open a second stream"
                );
                let wrapper = rpc_request(&body);
                assert_eq!(wrapper.action, 2);
                response(&mut read, "application/json+protobuf", b"[]").await;
                rpc_push(
                    &mut receive,
                    &wrapper.request_id,
                    2,
                    history,
                    "history-page",
                    true,
                )
                .await;
                if !unsupported_history {
                    expect_ack(&listener, "history-page").await;
                }
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), listener.accept())
                        .await
                        .is_err(),
                    "a send must wait for helper acceptance publication"
                );
                gate_checked_tx.send(()).unwrap();
                let (mut send, _) = listener.accept().await.unwrap();
                let (path, body) = request(&mut send).await;
                assert_eq!(path, crate::SEND_MESSAGE_PATH);
                let wrapper = rpc_request(&body);
                assert_eq!(wrapper.action, 3);
                if send_code == -1 {
                    send.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                } else {
                    response(&mut send, "application/json+protobuf", b"[]").await;
                    rpc_push(
                        &mut receive,
                        &wrapper.request_id,
                        3,
                        sent,
                        "send-reply",
                        true,
                    )
                    .await;
                    if send_code > 0 {
                        assert!(
                            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                                .await
                                .is_err(),
                            "send reply must wait for normalized outcome publication before ACK"
                        );
                        send_checked_tx.send(()).unwrap();
                        expect_ack(&listener, "send-reply").await;
                        rpc_push(
                            &mut receive,
                            &session_id,
                            16,
                            presence,
                            "presence-check",
                            true,
                        )
                        .await;
                        let (mut response_socket, _) = listener.accept().await.unwrap();
                        let (path, body) = request(&mut response_socket).await;
                        assert_eq!(path, crate::SEND_MESSAGE_PATH);
                        assert_eq!(rpc_request(&body).action, 17);
                        response(&mut response_socket, "application/json+protobuf", b"[]").await;
                        expect_ack(&listener, "presence-check").await;
                        presence_tx.send(()).unwrap();
                        if send_code == 1 {
                            for (payload, inbox) in [
                                (original_response, "original-lookup"),
                                (missing_response, "missing-lookup"),
                            ] {
                                let (mut lookup, _) = listener.accept().await.unwrap();
                                let (path, body) = request(&mut lookup).await;
                                assert_eq!(path, crate::SEND_MESSAGE_PATH);
                                let wrapper = rpc_request(&body);
                                assert_eq!(wrapper.action, 36);
                                response(&mut lookup, "application/json+protobuf", b"[]").await;
                                rpc_push(
                                    &mut receive,
                                    &wrapper.request_id,
                                    36,
                                    payload,
                                    inbox,
                                    true,
                                )
                                .await;
                                expect_ack(&listener, inbox).await;
                            }
                            let (mut mark, _) = listener.accept().await.unwrap();
                            let (path, body) = request(&mut mark).await;
                            assert_eq!(path, crate::SEND_MESSAGE_PATH);
                            let wrapper = rpc_request(&body);
                            assert_eq!(wrapper.action, 10);
                            response(&mut mark, "application/json+protobuf", b"[]").await;
                            // HTTP acceptance alone must not publish a read result.
                            rpc_push(
                                &mut receive,
                                &wrapper.request_id,
                                10,
                                mark_read_reply,
                                "mark-read",
                                true,
                            )
                            .await;
                            expect_ack(&listener, "mark-read").await;
                            let (mut refresh, _) = listener.accept().await.unwrap();
                            let wrapper = rpc_request(&request(&mut refresh).await.1);
                            assert_eq!(wrapper.action, 43);
                            response(&mut refresh, "application/json+protobuf", b"[]").await;
                            rpc_push(
                                &mut receive,
                                &wrapper.request_id,
                                43,
                                read_inventory,
                                "read-inventory",
                                true,
                            )
                            .await;
                            expect_ack(&listener, "read-inventory").await;
                            for (action, payload, id) in [
                                (38, mutation_success.clone(), "reaction-add"),
                                (38, mutation_rejection, "reaction-rejected"),
                                (46, mutation_success, "unpair"),
                            ] {
                                let (mut mutation, _) = listener.accept().await.unwrap();
                                let (path, body) = request(&mut mutation).await;
                                assert_eq!(path, crate::SEND_MESSAGE_PATH);
                                let wrapper = rpc_request(&body);
                                assert_eq!(wrapper.action, action);
                                response(&mut mutation, "application/json+protobuf", b"[]").await;
                                rpc_push(
                                    &mut receive,
                                    &wrapper.request_id,
                                    action,
                                    payload,
                                    id,
                                    true,
                                )
                                .await;
                                if action == 46 && unpair_ack_failure {
                                    let (mut ack, _) = listener.accept().await.unwrap();
                                    let (path, body) = request(&mut ack).await;
                                    assert_eq!(path, crate::ACK_MESSAGES_PATH);
                                    let body: Value = serde_json::from_slice(&body).unwrap();
                                    assert_eq!(body[1], json!([id]));
                                    ack.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                                } else {
                                    expect_ack(&listener, id).await;
                                }
                            }
                        }
                    }
                }
            }
            let mut byte = [0];
            assert_eq!(
                receive.read(&mut byte).await.unwrap(),
                0,
                "session must close receive when its owner leaves"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err(),
                "failed publication must not ACK or retry"
            );
        });
        let (commands, incoming) = tokio::sync::mpsc::channel(1);
        let (events, mut outgoing) = tokio::sync::mpsc::channel(1);
        let network = tokio::spawn(async move {
            session
                .run_live_at(
                    &endpoint,
                    crate::client(false).unwrap(),
                    crate::client(false).unwrap(),
                    incoming,
                    events,
                    renewal.then_some(Duration::ZERO),
                )
                .await
        });
        let inventory = match outgoing.recv().await {
            Some(inventory) => inventory,
            None => {
                let error = network.await.unwrap().unwrap_err();
                assert!(matches!(
                    error,
                    ProbeError::ReceiveProtocol(crate::receive::ReceiveError::Backpressure)
                ));
                panic!(
                    "A bounded startup burst must not close the session before inventory publication"
                );
            }
        };
        assert!(
            matches!(inventory.event, LiveEvent::Conversations(ref records) if records.len() == 1)
        );
        assert!(
            matches!(inventory.event, LiveEvent::Conversations(ref records) if records[0].capabilities.is_empty())
        );
        inventory.accepted.send(()).unwrap();
        let active = outgoing.recv().await.unwrap();
        assert!(matches!(active.event, LiveEvent::Online));
        active.accepted.send(()).unwrap();
        let capability_update = outgoing.recv().await.unwrap();
        assert!(
            matches!(capability_update.event, LiveEvent::ConversationUpdates(ref records) if records[0].capabilities.contains(&handover_core::messaging::MessagingCapability::Text))
        );
        if renewal {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(
                !network.is_finished(),
                "renewal must wait for current publication acceptance"
            );
            capability_update.accepted.send(()).unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), network)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(ProbeError::RegistrationRenewalDue)
            );
            tokio::time::timeout(Duration::from_secs(2), server)
                .await
                .unwrap()
                .unwrap();
            continue;
        }
        capability_update.accepted.send(()).unwrap();
        let message = outgoing.recv().await.unwrap();
        assert!(
            matches!(message.event, LiveEvent::Messages { ref records, .. } if records.len() == 1)
        );
        checked_rx.await.unwrap();
        if reject_push {
            drop(message.accepted);
        } else {
            message.accepted.send(()).unwrap();
            commands
                .send(LiveCommand::History {
                    conversation: Box::new(model.clone()),
                    cursor: None,
                    limit: 20,
                    fetch_id: Some(77),
                })
                .await
                .unwrap();
            if unsupported_history {
                let available = outgoing
                    .recv()
                    .await
                    .expect("supported records must survive a mixed history page");
                assert!(
                    matches!(available.event, LiveEvent::Messages { ref records, .. } if records.len() == 1)
                );
                available.accepted.send(()).unwrap();
            }
            let page = outgoing
                .recv()
                .await
                .expect("A failed history page must publish a failure, not close the live session");
            if unsupported_history {
                assert!(matches!(
                    page.event,
                    LiveEvent::HistoryUnavailable { fetch_id: Some(77) }
                ));
            } else {
                assert!(
                    matches!(page.event, LiveEvent::History { fetch_id: Some(77), ref page, .. } if page.messages.len() == 1)
                );
            }
            page.accepted.send(()).unwrap();
            let (media_accepted, media_gate) = tokio::sync::oneshot::channel();
            commands
                .send(LiveCommand::SendMedia {
                    request_id: "media-invalid".into(),
                    conversation: "thread-0".into(),
                    paths: vec![zeroize::Zeroizing::new(
                        "/nonexistent-handover-test/fixture.png".into(),
                    )],
                    caption: None,
                    accepted: media_gate,
                })
                .await
                .unwrap();
            gate_checked_rx.await.unwrap();
            media_accepted.send(()).unwrap();
            let failure = outgoing.recv().await.unwrap();
            assert!(
                matches!(failure.event, LiveEvent::SendResult { ref request_id, message: None, status: "failed:rejected", .. } if request_id == "media-invalid")
            );
            failure.accepted.send(()).unwrap();
            let (accepted, gate) = tokio::sync::oneshot::channel();
            commands
                .send(LiveCommand::SendText {
                    reply_to: None,
                    request_id: "send-test".into(),
                    conversation: "thread-0".into(),
                    text: zeroize::Zeroizing::new("hello".into()),
                    accepted: gate,
                })
                .await
                .unwrap();
            accepted.send(()).unwrap();
            if send_code > 0 {
                let result = outgoing.recv().await.unwrap();
                if send_code == 1 || send_code == 5 {
                    let expected = if send_code == 1 { Some("s") } else { None };
                    assert!(
                        matches!(result.event, LiveEvent::SendResult { ref request_id, ref message, status: "accepted", .. } if request_id == "send-test" && message.as_deref()==expected)
                    );
                } else {
                    assert!(matches!(
                        result.event,
                        LiveEvent::SendResult {
                            message: None,
                            status: "failed:rejected",
                            ..
                        }
                    ));
                }
                send_checked_rx.await.unwrap();
                result.accepted.send(()).unwrap();
                presence_rx.await.unwrap();
                if send_code == 1 {
                    for (target, fetch_id) in [("message", 700), ("missing", 701)] {
                        commands
                            .send(LiveCommand::FetchMessage {
                                conversation: Box::new(model.clone()),
                                message: target.into(),
                                fetch_id,
                            })
                            .await
                            .unwrap();
                        let original = outgoing.recv().await.unwrap();
                        assert!(
                            matches!(&original.event, LiveEvent::MessageLookup { message, fetch_id: actual, .. }
                            if *actual == fetch_id && message.as_ref().map(|message| message.id.local_id.as_str()) == if target == "message" { Some("message") } else { None })
                        );
                        original.accepted.send(()).unwrap();
                    }
                    commands
                        .send(LiveCommand::MarkRead {
                            conversation: "thread-0".into(),
                            message: Some("message".into()),
                        })
                        .await
                        .unwrap();
                    let refreshed = outgoing.recv().await.unwrap();
                    assert!(
                        matches!(refreshed.event, LiveEvent::ConversationUpdates(..)),
                        "mark-read must refresh attested conversation state"
                    );
                    refreshed.accepted.send(()).unwrap();
                    let read = outgoing.recv().await.unwrap();
                    assert!(
                        matches!(read.event, LiveEvent::Read { ref last_read_message, unread, .. }
                        if unread == unpair_ack_failure && last_read_message.as_deref() == if unread { None } else { Some("message") }),
                        "only the phone's refreshed unread count can clear the dot"
                    );
                    read.accepted.send(()).unwrap();
                    // Expired queued mutations must never reach the phone.
                    for action in [38, 46] {
                        let (result, completion) = tokio::sync::oneshot::channel();
                        drop(completion);
                        let command = if action == 38 {
                            LiveCommand::React {
                                conversation: "thread-0".into(),
                                message: "message".into(),
                                emoji: zeroize::Zeroizing::new("👍".into()),
                                add: true,
                                result,
                            }
                        } else {
                            LiveCommand::Unpair { result }
                        };
                        commands.send(command).await.unwrap();
                    }
                    for (action, expected) in [(38, true), (38, false), (46, true)] {
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = if action == 38 {
                            LiveCommand::React {
                                conversation: "thread-0".into(),
                                message: "message".into(),
                                emoji: zeroize::Zeroizing::new("👍".into()),
                                add: true,
                                result,
                            }
                        } else {
                            LiveCommand::Unpair { result }
                        };
                        commands.send(command).await.unwrap();
                        assert_eq!(
                            tokio::time::timeout(Duration::from_secs(2), completion)
                                .await
                                .unwrap()
                                .unwrap(),
                            expected
                        );
                    }
                }
            } else {
                assert!(
                    outgoing.recv().await.is_none(),
                    "uncertain send must not invent a result"
                );
            }
        }
        drop(commands);
        let result = tokio::time::timeout(Duration::from_secs(2), network)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.is_err(),
            reject_push || send_code <= 0 || unpair_ack_failure
        );
        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }
}

fn rpc_request(body: &[u8]) -> ActivationWrapper {
    let body: Value = serde_json::from_slice(body).unwrap();
    ActivationWrapper::decode(
        STANDARD
            .decode(body[1][11].as_str().unwrap())
            .unwrap()
            .as_slice(),
    )
    .unwrap()
}
async fn rpc_push(
    stream: &mut TcpStream,
    request_id: &str,
    action: i32,
    encrypted: Vec<u8>,
    id: &str,
    comma: bool,
) {
    if comma {
        chunk(stream, b",").await;
    }
    let rpc = SessionResponse {
        request_id: request_id.into(),
        action,
        encrypted,
    };
    let mut message = vec![Value::Null; 17];
    message[0] = json!(id);
    message[1] = json!(19);
    message[11] = json!(STANDARD.encode(rpc.encode_to_vec()));
    message[16] = json!(STANDARD.encode("synthetic-phone"));
    chunk(stream, &serde_json::to_vec(&json!([[], message])).unwrap()).await;
}
async fn expect_ack(listener: &TcpListener, id: &str) {
    let (mut ack, _) = listener.accept().await.unwrap();
    let (path, body) = request(&mut ack).await;
    assert_eq!(path, crate::ACK_MESSAGES_PATH);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body[1], json!([id]));
    response(&mut ack, "application/json+protobuf", b"[]").await;
}
