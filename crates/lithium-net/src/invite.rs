//! Secure connections for internet play (networking.md §4): netcode.io's
//! connect tokens, issued by the host itself, so a home PC needs no token
//! service.
//!
//! The host keeps a private key ([`HostKey`], a file beside its saves,
//! made on first use) and hands out **invites**: a connect token for the
//! addresses players will reach it at, valid for a while, written as a
//! small file (or one long line) the host sends a friend however it
//! likes (chat, mail). The joiner's game connects with the invite; the
//! host's netcode accepts only tokens its key made, encrypts the
//! connection with keys from the token, and refuses a token past its
//! expiry or used by another connection at the same time. The key never
//! leaves the host.
//!
//! An invite is the token's netcode bytes in base64url (no padding) after
//! a `lithium-invite-1:` prefix.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use renet_netcode::{ConnectToken, NETCODE_KEY_BYTES, generate_random_bytes};

use crate::transport::{fresh_client_id, now, protocol_id};

/// Prefix of an invite's text (its format's version).
pub const INVITE_PREFIX: &str = "lithium-invite-1:";

/// How long an invite stays valid by default: a day (provisional,
/// networking.md §20).
pub const DEFAULT_INVITE_SECONDS: u64 = 24 * 3600;

/// Seconds without packets before a secure connection times out.
const TIMEOUT_SECONDS: i32 = 15;

/// Why an invite or a key could not be made or read.
#[derive(Debug, thiserror::Error)]
pub enum InviteError {
    /// Reading or writing a file.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Not an invite (prefix, base64 or token bytes).
    #[error("not a Lithium invite: {0}")]
    Malformed(&'static str),
    /// netcode refused to make the token.
    #[error("making the invite: {0}")]
    Token(String),
}

/// The host's private key (module docs).
#[derive(Clone)]
pub struct HostKey(pub [u8; NETCODE_KEY_BYTES]);

impl std::fmt::Debug for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostKey(..)")
    }
}

impl HostKey {
    /// A fresh random key.
    pub fn random() -> Self {
        Self(generate_random_bytes())
    }

    /// The key in `path`, or a new one written there (the directory is
    /// made). Invites made with it stay valid across restarts.
    pub fn load_or_create(path: &Path) -> Result<Self, InviteError> {
        if let Ok(bytes) = std::fs::read(path) {
            let key: [u8; NETCODE_KEY_BYTES] = bytes
                .as_slice()
                .try_into()
                .map_err(|_| InviteError::Malformed("a host key is 32 bytes"))?;
            return Ok(Self(key));
        }
        let key = Self::random();
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, key.0)?;
        log::info!("net: made the host key {}", path.display());
        Ok(key)
    }

    /// An invite to the server at `addresses` (where the joiner reaches
    /// it: the public address behind a router's port forward, a LAN
    /// address), valid for `valid`.
    pub fn invite(&self, addresses: &[SocketAddr], valid: Duration) -> Result<String, InviteError> {
        if addresses.is_empty() {
            return Err(InviteError::Token("no address to invite to".into()));
        }
        let token = ConnectToken::generate(
            now(),
            protocol_id(),
            valid.as_secs().max(1),
            fresh_client_id(),
            TIMEOUT_SECONDS,
            addresses.iter().copied().take(32).collect(),
            None,
            &self.0,
        )
        .map_err(|e| InviteError::Token(e.to_string()))?;
        let mut bytes = Vec::with_capacity(2048);
        token.write(&mut bytes)?;
        Ok(format!("{INVITE_PREFIX}{}", base64url(&bytes)))
    }
}

/// Read an invite's text (surrounding whitespace allowed).
pub fn read_invite(text: &str) -> Result<ConnectToken, InviteError> {
    let body = text
        .trim()
        .strip_prefix(INVITE_PREFIX)
        .ok_or(InviteError::Malformed("no lithium-invite-1: prefix"))?;
    let bytes = unbase64url(body).ok_or(InviteError::Malformed("bad base64"))?;
    ConnectToken::read(&mut bytes.as_slice())
        .map_err(|_| InviteError::Malformed("not a connect token"))
}

/// The first address an invite names (where the joiner connects).
pub fn invite_address(token: &ConnectToken) -> Option<SocketAddr> {
    token.server_addresses.iter().flatten().next().copied()
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..chunk.len() + 1 {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn unbase64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = ALPHABET.iter().position(|&a| a == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips() {
        for n in 0..10 {
            let bytes: Vec<u8> = (0..n * 7 + 1).map(|i| (i * 37 + n) as u8).collect();
            assert_eq!(unbase64url(&base64url(&bytes)).unwrap(), bytes);
        }
        assert!(unbase64url("a+b").is_none());
    }

    #[test]
    fn an_invite_reads_back_and_junk_is_refused() {
        let key = HostKey::random();
        let at: SocketAddr = "203.0.113.5:7700".parse().unwrap();
        let text = key.invite(&[at], Duration::from_secs(60)).unwrap();
        let token = read_invite(&format!("  {text}\n")).unwrap();
        assert_eq!(invite_address(&token), Some(at));
        assert_eq!(token.protocol_id, protocol_id());
        assert!(read_invite("lithium-invite-1:AAAA").is_err());
        assert!(read_invite("hello").is_err());
        assert!(key.invite(&[], Duration::from_secs(1)).is_err());
    }
}
