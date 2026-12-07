use hmac::{Hmac, Mac as _};
use serde::Deserialize;
use sha2::Sha256;
use std::{
    fs::File,
    io::{self, Read as _},
    path::Path,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use zeroize::Zeroizing;

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const ACK: u8 = 1;
const DOMAIN: &[u8] = b"colossus-hosted-code-evaluator-v1";
const NONCE_LENGTH: usize = 32;
const INIT_LENGTH: usize = 2 + NONCE_LENGTH + 32;
const READY_LIMIT: usize = 128;
pub(super) type Key = Zeroizing<[u8; 32]>;
pub(super) type Binding = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Version {
    V1 = 1,
    V2 = 2,
}

#[derive(Clone, Copy)]
pub(super) enum Purpose {
    Probe = 1,
    Evaluate = 2,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerReady {
    #[serde(rename = "type")]
    message_type: String,
    version: u8,
}

pub(super) fn read_key(path: &Path) -> io::Result<Key> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != 32 {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid());
        }
    }
    let mut key = Zeroizing::new([0; 32]);
    file.read_exact(key.as_mut())?;
    Ok(key)
}

pub(super) async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    key: &Key,
    version: Version,
    purpose: Purpose,
    binding: Binding,
) -> io::Result<()> {
    let mut hello = [0; INIT_LENGTH];
    // The original HMAC framing authenticates the version, purpose and binding together.
    hello[0] = version as u8;
    hello[1] = purpose as u8;
    random(&mut hello[2..2 + NONCE_LENGTH])?;
    hello[2 + NONCE_LENGTH..].copy_from_slice(&binding);
    stream.write_all(&hello).await?;
    let mut nonce = [0; NONCE_LENGTH];
    let mut tag = [0; 32];
    // A v1-only endpoint closes an unsupported hello before sending a challenge.
    // Distinguish this from failed authentication or a post-authentication disconnect.
    nonce[0] = stream.read_u8().await.map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => {
            io::Error::new(io::ErrorKind::Unsupported, "evaluator hello was declined")
        }
        _ => error,
    })?;
    stream.read_exact(&mut nonce[1..]).await?;
    stream.read_exact(&mut tag).await?;
    proof(key, b"server", &hello, &nonce)
        .verify_slice(&tag)
        .map_err(|_| invalid())?;
    let reply = proof(key, b"client", &hello, &nonce)
        .finalize()
        .into_bytes();
    stream.write_all(&reply).await?;
    if stream.read_u8().await? != ACK {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
pub(super) async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    key: &Key,
) -> io::Result<(Version, Purpose)> {
    let mut hello = [0; INIT_LENGTH];
    stream.read_exact(&mut hello).await?;
    let has_binding = hello[2 + NONCE_LENGTH..].iter().any(|byte| *byte != 0);
    let version = match hello[0] {
        1 => Version::V1,
        2 => Version::V2,
        _ => return Err(invalid()),
    };
    let purpose = match (hello[1], has_binding) {
        (1, false) => Purpose::Probe,
        (2, true) => Purpose::Evaluate,
        _ => return Err(invalid()),
    };
    let mut nonce = [0; NONCE_LENGTH];
    random(&mut nonce)?;
    let response = proof(key, b"server", &hello, &nonce)
        .finalize()
        .into_bytes();
    stream.write_all(&nonce).await?;
    stream.write_all(&response).await?;
    let mut reply = [0; 32];
    stream.read_exact(&mut reply).await?;
    proof(key, b"client", &hello, &nonce)
        .verify_slice(&reply)
        .map_err(|_| invalid())?;
    Ok((version, purpose))
}

/// Read only the trusted worker's versioned readiness packet. Return the exact
/// bytes for the evaluator so the main engine protocol still owns its handshake.
pub(super) async fn read_ready(
    reader: &mut (impl AsyncRead + Unpin),
    expected: Version,
) -> io::Result<Vec<u8>> {
    let mut header = [0; 4];
    reader.read_exact(&mut header).await?;
    let size = u32::from_be_bytes(header) as usize;
    if !(1..=READY_LIMIT).contains(&size) {
        return Err(invalid());
    }
    let mut bytes = header.to_vec();
    bytes.resize(4 + size, 0);
    reader.read_exact(&mut bytes[4..]).await?;
    let ready: WorkerReady = serde_json::from_slice(&bytes[4..]).map_err(|_| invalid())?;
    if ready.message_type != "ready" || ready.version != expected as u8 {
        return Err(invalid());
    }
    Ok(bytes)
}

fn proof(key: &Key, role: &[u8], hello: &[u8], nonce: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_ref())
        .expect("fixed-length hosted evaluator HMAC key");
    mac.update(DOMAIN);
    mac.update(role);
    mac.update(hello);
    mac.update(nonce);
    mac
}

fn random(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(|_| io::Error::other("evaluator entropy unavailable"))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid hosted evaluator handshake",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_the_version_purpose_and_both_parties_before_acknowledgement() {
        let key = Zeroizing::new([3; 32]);
        for version in [Version::V1, Version::V2] {
            let (mut client, mut server) = tokio::io::duplex(256);
            let (client, server) = tokio::join!(
                initiate(&mut client, &key, version, Purpose::Evaluate, [9; 32]),
                async {
                    let (accepted_version, purpose) = accept(&mut server, &key).await?;
                    assert_eq!(accepted_version, version);
                    assert!(matches!(purpose, Purpose::Evaluate));
                    server.write_u8(ACK).await
                }
            );
            client.unwrap();
            server.unwrap();
        }
    }

    #[tokio::test]
    async fn mismatched_peer_cannot_receive_ack_or_guest_data() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let (client, server) = tokio::join!(
            async move {
                initiate(
                    &mut client,
                    &Zeroizing::new([3; 32]),
                    Version::V2,
                    Purpose::Evaluate,
                    [9; 32],
                )
                .await
            },
            async move { accept(&mut server, &Zeroizing::new([4; 32])).await }
        );
        assert!(client.is_err());
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn guest_connection_requires_an_execution_binding() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let key = Zeroizing::new([7; 32]);
        let (client, server) = tokio::join!(
            initiate(&mut client, &key, Version::V2, Purpose::Evaluate, [0; 32]),
            async move { accept(&mut server, &Zeroizing::new([7; 32])).await }
        );
        assert!(client.is_err());
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn requires_the_exact_containment_ready_frame() {
        let v1 = &b"\0\0\0\x1c{\"type\":\"ready\",\"version\":1}"[..];
        let v2 = &b"\0\0\0\x1c{\"type\":\"ready\",\"version\":2}"[..];
        for (mut reader, version, accepted) in [
            (v1, Version::V1, true),
            (v2, Version::V2, true),
            (v2, Version::V1, false),
            (v1, Version::V2, false),
        ] {
            assert_eq!(read_ready(&mut reader, version).await.is_ok(), accepted);
        }
        let mut reader = &b"\0\0\0\x81"[..];
        assert!(read_ready(&mut reader, Version::V2).await.is_err());
    }
}
