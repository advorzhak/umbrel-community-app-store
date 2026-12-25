use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::ServerName;
use secp256k1::Keypair;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::client_async_with_config;
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use url::{Host, Url};

use crate::event::{self, Event};

const MAX_FRAME: usize = 512 * 1024;
const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
static CERTIFICATES: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub fn relay_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let host = url.host()?;
    if !matches!(url.scheme(), "ws" | "wss")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    match host {
        Host::Ipv4(ip) if !public_ip(ip.into()) => None,
        Host::Ipv6(ip) if !public_ip(ip.into()) => None,
        Host::Domain(name) if !name.contains('.') || name.ends_with(".local") => None,
        _ => Some(url),
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        [0 | 10 | 127, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
            | [224..=255, ..]
    )
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    (0x2000..=0x3fff).contains(&a)
        && !(a == 0x2001 && (b < 0x0200 || b == 0xdb8))
        && a != 0x2002
        && !(a == 0x3fff && b < 0x1000)
}

async fn connect(url: &Url) -> Result<Box<dyn Io>> {
    let host = match url.host().context("relay URL has no host")? {
        Host::Domain(host) => host.to_owned(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    let port = url
        .port_or_known_default()
        .context("relay URL has no port")?;
    let addresses = lookup_host((host.as_str(), port))
        .await?
        .collect::<Vec<_>>();
    ensure!(
        !addresses.is_empty() && addresses.iter().all(|addr| public_ip(addr.ip())),
        "relay DNS did not resolve exclusively to public addresses"
    );

    // Dial the checked addresses directly. The URL is still used for Host and TLS SNI.
    let tcp = TcpStream::connect(addresses.as_slice()).await?;
    if url.scheme() == "ws" {
        return Ok(Box::new(tcp));
    }
    let config = CERTIFICATES.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("supported TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    });
    let tls = TlsConnector::from(config.clone())
        .connect(ServerName::try_from(host)?, tcp)
        .await?;
    Ok(Box::new(tls))
}

pub async fn query(
    url: &Url,
    filter: Value,
    limit: usize,
    signer: Option<&Keypair>,
) -> Result<Vec<Event>> {
    ensure!(
        signer.is_none() || url.scheme() == "wss",
        "relay authentication requires wss"
    );
    tokio::time::timeout(TIMEOUT, async {
        let io = connect(url).await?;
        request_on(url.as_str(), io, filter, limit, signer).await
    })
    .await
    .context("relay request timed out")?
}

async fn request_on(
    url: &str,
    io: Box<dyn Io>,
    filter: Value,
    limit: usize,
    signer: Option<&Keypair>,
) -> Result<Vec<Event>> {
    // This handshake does not follow redirects.
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        "User-Agent",
        "Ditto-Relay/2.5.3 (Umbrel public event sync)".parse()?,
    );
    let (mut socket, _) = client_async_with_config(request, io, Some(config)).await?;
    socket
        .send(Message::Text(
            json!(["REQ", "sync", filter]).to_string().into(),
        ))
        .await?;
    let mut sub = "sync";
    let mut challenge = None;
    let mut auth_id = None;
    let mut waiting_for_auth = false;
    let mut events = Vec::new();
    let mut received = 0usize;
    while let Some(message) = socket.next().await {
        let message = message?;
        if message.is_ping() {
            socket.flush().await?;
        }
        let Message::Text(text) = message else {
            continue;
        };
        received += text.len();
        ensure!(
            received <= MAX_RESPONSE,
            "relay response exceeded byte limit"
        );
        let value: Value = serde_json::from_str(&text)?;
        let kind = value.get(0).and_then(Value::as_str);
        let reference = value.get(1).and_then(Value::as_str);
        let payload = value.get(2).unwrap_or(&Value::Null);
        match (kind, reference) {
            (Some("EVENT"), Some(id)) if id == sub && !waiting_for_auth => {
                ensure!(
                    events.len() < limit,
                    "relay exceeded the requested event limit"
                );
                events.push(serde_json::from_value(payload.clone())?);
            }
            (Some("AUTH"), Some(token)) if sub == "sync" && auth_id.is_none() => {
                ensure!(
                    token.len() <= 4096,
                    "relay sent an oversized authentication challenge"
                );
                challenge = Some(token.to_owned());
                waiting_for_auth |= signer.is_some();
            }
            (Some("EOSE"), Some(id)) if id == sub && !waiting_for_auth => {
                let more_with_auth = payload
                    .as_array()
                    .is_some_and(|hints| hints.iter().any(|hint| hint == "auth"));
                if !more_with_auth {
                    return Ok(events);
                }
                ensure!(
                    sub == "sync",
                    "relay still restricts results after authentication"
                );
                waiting_for_auth = true;
            }
            (Some("CLOSED"), Some(id)) if id == sub => {
                let reason = payload.as_str().unwrap_or_default();
                if reason.starts_with("auth-required:") && sub == "sync" {
                    waiting_for_auth = true;
                } else if reason.starts_with("restricted:")
                    || reason.starts_with("payment-required:")
                {
                    bail!(
                        "relay restricted access. Check the signing key's relay membership or subscription"
                    );
                } else {
                    bail!("relay refused the subscription");
                }
            }
            (Some("OK"), Some(id)) if waiting_for_auth && auth_id.as_deref() == Some(id) => {
                ensure!(
                    payload.as_bool() == Some(true),
                    "relay rejected NIP-42 authentication"
                );
                sub = "authenticated-sync";
                waiting_for_auth = false;
                events.clear();
                socket
                    .send(Message::Text(
                        json!(["REQ", sub, filter]).to_string().into(),
                    ))
                    .await?;
            }
            _ => {}
        }
        ensure!(
            !waiting_for_auth || signer.is_some(),
            "relay requires NIP-42 authentication. Save a member key under Relay authentication and use a wss:// source."
        );
        if let (true, None, Some(signer), Some(challenge)) =
            (waiting_for_auth, &auth_id, signer, challenge.as_ref())
        {
            let event = Event::sign(
                signer,
                u64::from(event::now()),
                22242,
                vec![
                    vec!["relay".into(), url.into()],
                    vec!["challenge".into(), challenge.clone()],
                ],
                String::new(),
            );
            auth_id = Some(event.id.clone());
            socket
                .send(Message::Text(json!(["AUTH", event]).to_string().into()))
                .await?;
        }
    }
    bail!("relay disconnected before completing the subscription")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::{WebSocketStream, accept_async};

    #[test]
    fn private_endpoints_are_excluded() {
        for address in [
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "127.5.5.5",
            "172.17.0.1",
            "100.100.100.200",
            "192.168.1.1",
            "169.254.169.254",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        assert!(public_ip("2606:4700::1111".parse().unwrap()));
        assert!(relay_url("wss://user:password@example.com").is_none());
        assert!(relay_url("wss://umbrel.local/").is_none());
        assert!(relay_url("wss://example.com/paid").is_some());
    }

    async fn receive(socket: &mut WebSocketStream<tokio::io::DuplexStream>) -> Value {
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
    }

    async fn send(socket: &mut WebSocketStream<tokio::io::DuplexStream>, value: Value) {
        socket
            .send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn signs_a_challenge_and_retries_the_same_filter() {
        for require in [
            json!(["EOSE", "sync"]),
            json!(["CLOSED", "sync", "auth-required: member key required"]),
            json!(["EOSE", "sync", ["auth"]]),
        ] {
            let (client, server) = tokio::io::duplex(4096);
            let relay = "wss://relay.example.com/paid";
            let signer = Keypair::from_secret_bytes([7; 32]).unwrap();
            let pubkey = crate::key::pubkey(&signer);
            let filter = json!({"kinds": [1], "limit": 10});
            let query = request_on(relay, Box::new(client), filter.clone(), 10, Some(&signer));
            let fixture = async {
                let mut socket = accept_async(server).await.unwrap();
                assert_eq!(receive(&mut socket).await, json!(["REQ", "sync", filter]));
                send(&mut socket, json!(["AUTH", "member challenge"])).await;
                send(&mut socket, require).await;
                let auth = receive(&mut socket).await;
                assert_eq!(auth[0], "AUTH");
                let event: Event = serde_json::from_value(auth[1].clone()).unwrap();
                assert_eq!(event.kind, 22242);
                assert_eq!(event.pubkey, pubkey);
                assert_eq!(
                    event.tags,
                    vec![vec!["relay", relay], vec!["challenge", "member challenge"]]
                );
                assert!(event.verify().is_ok());
                send(&mut socket, json!(["OK", event.id, true, ""])).await;
                assert_eq!(
                    receive(&mut socket).await,
                    json!(["REQ", "authenticated-sync", filter])
                );
                let note = event::tests::signed(2, 12, 1, Vec::new(), "synced");
                send(&mut socket, json!(["EVENT", "authenticated-sync", note])).await;
                send(&mut socket, json!(["EOSE", "authenticated-sync"])).await;
                note
            };
            let (actual, expected) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(query, fixture)
            })
            .await
            .unwrap();
            assert_eq!(actual.unwrap()[0].id, expected.id);
        }
    }

    #[tokio::test]
    async fn public_query_does_not_sign_and_checks_eose() {
        for reply in [
            None,
            Some(json!([
                "CLOSED",
                "sync",
                "auth-required: member key required"
            ])),
            Some(json!(["EOSE", "sync"])),
        ] {
            let should_complete = reply.as_ref().is_some_and(|frame| frame[0] == "EOSE");
            let (client, server) = tokio::io::duplex(4096);
            let query = request_on(
                "wss://relay.example.com/",
                Box::new(client),
                json!({}),
                4,
                None,
            );
            let fixture = async {
                let mut socket = accept_async(server).await.unwrap();
                receive(&mut socket).await;
                send(&mut socket, json!(["AUTH", "unused challenge"])).await;
                if let Some(reply) = reply {
                    send(&mut socket, reply).await;
                    assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
                }
            };
            let (actual, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(query, fixture)
            })
            .await
            .unwrap();
            assert_eq!(actual.is_ok(), should_complete);
        }
    }
}
