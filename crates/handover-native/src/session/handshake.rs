use std::net::TcpStream;
use std::sync::Arc;
use std::time::Instant;

use handover_core::StateEvent;
use openssl::ssl::{SslAcceptor, SslMethod, SslStream, SslVerifyMode, SslVersion};
use sha2::{Digest, Sha256};
use tracing::warn;

use super::ConnectionStream;
use crate::identity::{fingerprint, validate_peer_certificate};
use crate::limits::*;
use crate::pairing::{comparison_code, is_lowercase_hex, parse_nonce};
use crate::protocol::*;
use crate::{Candidate, NativeBackend, NativeError, Peer};

impl NativeBackend {
    pub(super) fn accept_tls(
        &self,
        stream: TcpStream,
    ) -> Result<(SslStream<ConnectionStream>, String), NativeError> {
        // One deadline covers TLS and the first frame, including reads
        // OpenSSL makes internally while assembling a TLS record.
        stream.set_nodelay(true)?;
        let stream = ConnectionStream::new(stream, Instant::now() + CONNECTION_SETUP_TIMEOUT);
        let mut builder = SslAcceptor::mozilla_modern_v5(SslMethod::tls())?;
        builder.set_min_proto_version(Some(SslVersion::TLS1_3))?;
        builder.set_certificate(&self.certificate)?;
        builder.set_private_key(&self.key)?;
        builder.set_verify_callback(
            SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT,
            |_preverified, _context| true,
        );
        let tls = match builder.build().accept(stream) {
            Ok(tls) => tls,
            Err(error) => {
                warn!(%error, "native TLS handshake failed");
                return Err(NativeError::InvalidFrame);
            }
        };
        let cert = tls
            .ssl()
            .peer_certificate()
            .ok_or(NativeError::InvalidFrame)?;
        validate_peer_certificate(&cert)?;
        let peer_fp = fingerprint(&cert)?;
        Ok((tls, peer_fp))
    }

    pub(super) fn register_connecting(
        &self,
        peer: &Peer,
        peer_fp: &str,
        pair_commit: Option<String>,
    ) -> Result<bool, NativeError> {
        let mut inner = self.lock_inner();
        if inner.active.contains_key(&peer.id) || !inner.connecting.insert(peer.id.clone()) {
            // A live session for this peer must not be overwritten by a
            // second concurrent connection with the same identity.
            return Err(NativeError::InvalidFrame);
        }
        let known = inner
            .peers
            .peers
            .get(&peer.id)
            .is_some_and(|p| p.fingerprint == peer_fp);
        if !known {
            inner
                .pending
                .retain(|_, candidate| candidate.created.elapsed() < PAIRING_TIMEOUT);
            // Pairing must not occupy the full listener pool.
            if inner.pending.len() >= MAX_PENDING_PAIRINGS {
                inner.connecting.remove(&peer.id);
                return Err(NativeError::InvalidFrame);
            }
            let Some(commit) = pair_commit.filter(|c| is_lowercase_hex(c, 64)) else {
                // Unknown peers must commit to a fresh nonce so the ceremony
                // code is not a static function of certificates.
                inner.connecting.remove(&peer.id);
                return Err(NativeError::InvalidFrame);
            };
            inner.pending.insert(
                peer.id.clone(),
                Candidate {
                    peer: peer.clone(),
                    code: String::new(),
                    commit,
                    approved: false,
                    created: Instant::now(),
                },
            );
        }
        Ok(known)
    }

    pub(super) fn complete_pairing(
        &self,
        tls: &mut SslStream<ConnectionStream>,
        peer: &Peer,
        peer_fp: &str,
        nonce_hex: &str,
        event: &Arc<dyn Fn(StateEvent) + Send + Sync>,
    ) -> Result<(), NativeError> {
        let deadline = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
            .get(&peer.id)
            .ok_or(NativeError::InvalidFrame)?
            .created
            + PAIRING_TIMEOUT;
        tls.get_mut().start_pairing(deadline);
        write_frame(
            tls,
            &Message::PairOpen {
                protocol: WIRE_VERSION,
                nonce: nonce_hex.to_owned(),
            },
        )?;
        // Both sides committed to a fresh nonce in their hellos and now reveal
        // openings, verify against commitments, and require out-of-band approval.
        let mut opened = false;
        let mut phone_confirmed = false;
        loop {
            tls.get_ref().remaining_time()?;
            match read_frame(tls) {
                Ok(Message::PairOpen {
                    protocol: WIRE_VERSION,
                    nonce: peer_nonce,
                }) => {
                    if opened {
                        return Err(NativeError::InvalidFrame);
                    }
                    let bytes = parse_nonce(&peer_nonce).ok_or(NativeError::InvalidFrame)?;
                    let mut inner = self.lock_inner();
                    let candidate = inner
                        .pending
                        .get_mut(&peer.id)
                        .ok_or(NativeError::InvalidFrame)?;
                    if hex::encode(Sha256::digest(bytes)) != candidate.commit {
                        return Err(NativeError::InvalidFrame);
                    }
                    let canonical_peer_nonce = hex::encode(bytes);
                    candidate.code =
                        comparison_code(&self.id, nonce_hex, peer_fp, &canonical_peer_nonce);
                    opened = true;
                    drop(inner);
                    (event)(StateEvent::PairingChanged);
                }
                Ok(Message::PairConfirm {
                    protocol: WIRE_VERSION,
                    code,
                }) => {
                    let expected = self
                        .inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pending
                        .get(&peer.id)
                        .map_or(String::new(), |candidate| candidate.code.clone());
                    if expected.is_empty() || code.as_deref() != Some(expected.as_str()) {
                        return Err(NativeError::InvalidFrame);
                    }
                    phone_confirmed = true;
                }
                Ok(Message::Ping {
                    protocol: WIRE_VERSION,
                }) => write_frame(
                    tls,
                    &Message::Pong {
                        protocol: WIRE_VERSION,
                    },
                )?,
                Err(NativeError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                _ => return Err(NativeError::InvalidFrame),
            }
            let mut inner = self.lock_inner();
            if phone_confirmed && inner.pending.get(&peer.id).is_some_and(|p| p.approved) {
                tls.get_mut().finish_setup()?;
                let mut peers = inner.peers.clone();
                peers.peers.insert(peer.id.clone(), peer.clone());
                self.save_peers(&peers)?;
                inner.peers = peers;
                inner.pending.remove(&peer.id);
                return Ok(());
            }
        }
    }
}
